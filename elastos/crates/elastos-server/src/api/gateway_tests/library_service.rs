//! Home's service `library` on a whole Home with files.

use super::*;
use crate::api::gateway::gateway_library_service::{
    answer, question, Answer, Hand, Question, MAX_BODY,
};
use elastos_compute::providers::screen::words::{operations, Kind, Refused, Service, Why};

struct Home {
    _dir: tempfile::TempDir,
    state: GatewayState,
    context: HomeLaunchTokenContext,
    token: String,
    root: String,
}

impl Home {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = library_test_state(dir.path()).await;
        let authority = passkey_authority_with_name(dir.path(), Some("admin"));
        let apps = [LIBRARY_CAPSULE_ID, HOME_CAPSULE_ID];
        let token = app_token_for_authority_apps(dir.path(), LIBRARY_CAPSULE_ID, &authority, &apps);
        let mut headers = HeaderMap::new();
        headers.insert(HOST, "localhost".parse().unwrap());
        headers.insert("origin", "null".parse().unwrap());
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        let apps = &[LIBRARY_CAPSULE_ID];
        let context =
            require_home_launch_token_for_any_context(dir.path(), &headers, apps).unwrap();
        let root = crate::auth::principal_localhost_root(&authority.principal_id);
        Self {
            _dir: dir,
            state,
            context,
            token,
            root,
        }
    }

    fn docs(&self, name: &str) -> String {
        format!("{}/Documents/{name}", self.root)
    }

    async fn ask(&self, operation: &str, params: Value) -> Result<Value, Refused> {
        match answer(&self.state, &self.context, operation, params, &|| false).await? {
            Answer::Done(value) => Ok(value),
            Answer::Hand(hand) => panic!("{operation} is a hand: {hand:?}"),
        }
    }

    async fn hand(&self, operation: &str, params: Value) -> Result<Hand, Refused> {
        match answer(&self.state, &self.context, operation, params, &|| false).await? {
            Answer::Hand(hand) => Ok(hand),
            Answer::Done(value) => panic!("{operation} is done: {value}"),
        }
    }

    /// A file as it comes from the person's device.
    async fn keep(&self, folder: &str, name: &str, bytes: &'static [u8]) -> Value {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("uri", &format!("{folder}/{name}"));
        let request = test_browser_request("localhost:61180", "null")
            .method("PUT")
            .uri(format!("/api/provider/object/upload?{}", query.finish()))
            .header("content-type", "application/octet-stream")
            .header("x-elastos-home-token", &self.token)
            .body(Body::from(bytes))
            .unwrap();
        let app = gateway_router(self.state.clone());
        let answer = app.oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let id = format!("{folder}/{name}");
        let mut look = self.ask("look", json!({ "id": id })).await.unwrap();
        look["object"].take()
    }

    async fn question(&self, operation: &str, params: Value) -> Result<Question, Refused> {
        question(&self.state, &self.context, operation, params, &[]).await
    }

    async fn names(&self, folder: &str) -> String {
        let list = self.ask("list", json!({ "id": folder })).await.unwrap();
        let names: Vec<_> = list["objects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| it["name"].as_str().unwrap())
            .collect();
        assert_eq!(list["total"], names.len());
        names.join(" ")
    }
}

/// No answer names a place on the disk, a token or a person.
fn says_nothing_more(home: &Home, answer: &Value) {
    let text = answer.to_string();
    assert!(
        !text.contains(home.state.data_dir.to_str().unwrap()),
        "{text}"
    );
    for hidden in ["token", "session", "principal", "schema", "capabilit"] {
        assert!(!text.contains(hidden), "{hidden} in {text}");
    }
}

#[tokio::test]
async fn library_service_names_places_and_lists_a_folder_in_parts() {
    let home = Home::new().await;
    let places = home.ask("places", json!({})).await.unwrap();
    let named = places["places"].as_array().unwrap();
    let trash = named.iter().find(|place| place["kind"] == "trash").unwrap();
    assert_eq!(
        (&trash["name"], &trash["empty"]),
        (&json!("Trash"), &json!(true))
    );
    assert!(named
        .iter()
        .any(|place| place["kind"] == "spaces" && place["id"] == "localhost://WebSpaces"));
    let documents = format!("{}/Documents", home.root);
    assert!(named
        .iter()
        .any(|place| place["kind"] == "documents" && place["id"] == documents));
    says_nothing_more(&home, &places);

    assert_eq!(home.names(&documents).await, "");
    home.ask("make-folder", json!({"in": home.root, "name": "Documents"}))
        .await
        .ok();
    for name in ["b.txt", "A.txt", "c.md"] {
        home.keep(&documents, name, b"words").await;
    }
    home.ask("make-folder", json!({"in": documents, "name": "zoo"}))
        .await
        .unwrap();
    assert_eq!(home.names(&documents).await, "zoo A.txt b.txt c.md");
    let part = home
        .ask("list", json!({"id": documents, "from": 1, "max": 2}))
        .await
        .unwrap();
    let names: Vec<_> = part["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["name"].clone())
        .collect();
    assert_eq!(
        (names, &part["total"]),
        (vec![json!("A.txt"), json!("b.txt")], &json!(4))
    );
    says_nothing_more(&home, &part);
    for max in [0, 501] {
        let refusal = home
            .ask("list", json!({"id": documents, "max": max}))
            .await
            .unwrap_err();
        assert_eq!(refusal.why, Why::Invalid);
    }
    let gone = home
        .ask("list", json!({"id": home.docs("nowhere")}))
        .await
        .unwrap_err();
    assert_eq!(
        (gone.why, gone.said.as_str()),
        (Why::NotFound, "This item is no longer there.")
    );
}

#[tokio::test]
async fn library_service_makes_renames_moves_and_brings_back() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let made = home
        .ask("make-folder", json!({"in": documents, "name": "Plans"}))
        .await
        .unwrap();
    let folder = &made["object"];
    assert_eq!(
        (&folder["kind"], &folder["name"]),
        (&json!("folder"), &json!("Plans"))
    );
    assert!(folder["can"].as_array().unwrap().contains(&json!("keep")));
    let again = home
        .ask("make-folder", json!({"in": documents, "name": "Plans"}))
        .await
        .unwrap();
    assert_eq!(again["object"]["id"], folder["id"], "it is there already");
    let made = home
        .ask("make-file", json!({"in": documents, "name": "a.txt"}))
        .await
        .unwrap();
    assert_eq!(made["object"]["size"], 0);
    let taken = home
        .ask("make-folder", json!({"in": documents, "name": "a.txt"}))
        .await
        .unwrap_err();
    assert_eq!(taken.why, Why::Conflict, "a file has this name");
    let again = home
        .ask("make-file", json!({"in": documents, "name": "a.txt"}))
        .await
        .unwrap_err();
    assert_eq!(again.why, Why::Conflict);
    for name in ["", "..", "a/b", "a\\b", "a\nb"] {
        let wrong = home
            .ask("make-file", json!({"in": documents, "name": name}))
            .await
            .unwrap_err();
        assert_eq!(wrong.why, Why::Invalid, "{name:?}");
    }

    let renamed = home
        .ask("rename", json!({"id": home.docs("a.txt"), "name": "b.txt"}))
        .await
        .unwrap();
    let revision = renamed["object"]["revision"].clone();
    let stale = json!({"id": home.docs("b.txt"), "name": "c.txt", "revision": "rev:old"});
    assert_eq!(
        home.ask("rename", stale).await.unwrap_err().why,
        Why::Conflict
    );
    let to = home.docs("Plans");
    let moved = json!({"id": home.docs("b.txt"), "to": to, "revision": revision});
    let moved = home.ask("move", moved).await.unwrap();
    assert_eq!(moved["object"]["id"], home.docs("Plans/b.txt"));
    let copied = home
        .ask(
            "copy",
            json!({"id": home.docs("Plans/b.txt"), "to": documents}),
        )
        .await
        .unwrap();
    assert_eq!(copied["object"]["id"], home.docs("b.txt"));
    assert_eq!(
        home.ask("move", json!({"id": home.docs("b.txt")}))
            .await
            .unwrap_err()
            .why,
        Why::Invalid
    );

    let trashed = home
        .ask("trash", json!({"id": home.docs("Plans/b.txt")}))
        .await
        .unwrap();
    let id = trashed["object"]["id"].clone();
    assert_eq!(trashed["object"]["was_in"], home.docs("Plans"));
    assert_eq!(trashed["object"]["can"], json!(["restore", "delete"]));
    let restored = home.ask("restore", json!({ "id": id })).await.unwrap();
    assert_eq!(restored["object"]["id"], home.docs("Plans/b.txt"));
    let trashed = home
        .ask("trash", json!({"id": home.docs("Plans/b.txt")}))
        .await
        .unwrap();
    let elsewhere = json!({"id": trashed["object"]["id"], "to": format!("{}/Pictures", home.root)});
    let restored = home.ask("restore", elsewhere).await.unwrap();
    assert_eq!(
        restored["object"]["id"],
        format!("{}/Pictures/b.txt", home.root)
    );
    let gone = home
        .ask("look", json!({"id": home.docs("Plans/b.txt")}))
        .await
        .unwrap_err();
    assert_eq!(gone.why, Why::NotFound);
}

#[tokio::test]
async fn library_service_does_many_at_once_and_tells_what_did_not_go() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let (one, two) = (
        home.keep(&documents, "1", b"1").await,
        home.keep(&documents, "2", b"2").await,
    );
    let ids = json!([one["id"], home.docs("nowhere"), two["id"]]);
    let revisions = json!([one["revision"], "", "rev:old"]);
    let answer = home
        .ask("trash", json!({"ids": ids, "revisions": revisions}))
        .await
        .unwrap();
    assert_eq!(answer["objects"].as_array().unwrap().len(), 1);
    let why: Vec<_> = answer["refused"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["why"].as_str().unwrap())
        .collect();
    assert_eq!(
        why,
        [
            "This item is no longer there.",
            "This item changed in the meantime."
        ]
    );
    assert_eq!(home.names(&documents).await, "2");
    for wrong in [
        json!({"ids": []}),
        json!({"ids": ["a"], "id": "a"}),
        json!({"ids": ["a"], "revisions": ["1", "2"]}),
        json!({"ids": vec!["a"; 1_001]}),
        json!({"id": "a", "principal_id": "somebody else"}),
    ] {
        assert_eq!(
            home.ask("trash", wrong).await.unwrap_err().why,
            Why::Invalid
        );
    }

    assert_eq!(answer["refused"][1]["kind"], "conflict");
}

/// The yes is for what the question named. Whatever comes to Trash while it
/// stands there stays, and an app cannot leave that out.
#[tokio::test]
async fn library_service_empties_the_trash_that_the_question_named() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    for name in ["1", "2", "3", "4", "5", "6"] {
        let kept = home.keep(&documents, name, b"x").await;
        home.ask("trash", json!({"id": kept["id"]})).await.unwrap();
    }
    let trash = format!("{}/.Trash", home.root);
    let seen = || async {
        let look = home.ask("look", json!({ "id": trash })).await.unwrap();
        json!({"revision": look["object"]["revision"]})
    };
    for nothing in [json!({}), json!({"revision": ""}), json!({"revision": " "})] {
        let asked = home.question("empty-trash", nothing.clone()).await;
        assert_eq!(asked.unwrap_err().why, Why::Invalid, "{nothing}");
        let emptied = home.ask("empty-trash", nothing.clone()).await;
        assert_eq!(emptied.unwrap_err().why, Why::Invalid, "{nothing}");
    }
    let first = seen().await;
    let asked = home.question("empty-trash", first.clone()).await.unwrap();
    assert_eq!(
        (asked.title.as_str(), asked.yes, asked.danger),
        ("Empty Trash?", "Empty Trash", true)
    );
    assert_eq!(
        asked.text,
        "1, 2, 3, 4, 5 and 1 more. All 6 items in Trash will be deleted for good. This cannot be undone."
    );
    // One more goes to Trash before the yes.
    let late = home.keep(&documents, "late", b"x").await;
    home.ask("trash", json!({"id": late["id"]})).await.unwrap();
    let refusal = home.ask("empty-trash", first.clone()).await.unwrap_err();
    assert_eq!(refusal.why, Why::Conflict);
    let refusal = home.question("empty-trash", first).await.unwrap_err();
    assert_eq!(
        refusal.why,
        Why::Conflict,
        "nobody is asked about an old one"
    );
    assert_eq!(home.names(&trash).await, "1 2 3 4 5 6 late");
    let emptied = home.ask("empty-trash", seen().await).await.unwrap();
    assert_eq!(emptied, json!({"count": 7}));
    let nothing = home.question("empty-trash", seen().await).await;
    assert_eq!(nothing.unwrap_err().said, "Trash is empty.");
}

/// What an earlier release published from Documents is named on its file, and
/// Library takes it back after a question.
#[tokio::test]
async fn library_service_shows_and_takes_back_a_published_document() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    // Without the helper that knows, nobody says "not published".
    let note = home.keep(&documents, "note.txt", b"x").await;
    let list = home.ask("list", json!({ "id": documents })).await.unwrap();
    assert_eq!(list["unsure"], true);
    let look = home.ask("look", json!({"id": note["id"]})).await.unwrap();
    assert_eq!(look["unsure"], true);

    let registry = home.state.provider_registry.clone().unwrap();
    let provider = crate::documents::DocumentsProvider::new(
        home.state.data_dir.clone(),
        Arc::downgrade(&registry),
    );
    let provider = Arc::new(provider);
    crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
        .await
        .expect("test provider claim");
    let ask = |mut body: Value| {
        body["principal_id"] = json!(home.context.principal_id());
        let registry = registry.clone();
        async move { registry.send_raw("documents", &body).await.unwrap() }
    };
    let made = ask(json!({"op": "create", "title": "Old page"})).await;
    let document = &made["data"]["document"];
    let id = document["working_copy_uri"].clone();
    ask(json!({"op": "publish", "doc_did": document["doc_did"]})).await;

    let list = home.ask("list", json!({ "id": documents })).await.unwrap();
    assert!(list["unsure"].is_null());
    let object = |id: &Value| {
        let mut all = list["objects"].as_array().unwrap().iter();
        all.find(|it| it["id"] == *id).unwrap().clone()
    };
    let shown = object(&id);
    assert_eq!(
        (&shown["sharing"], &shown["shared"]),
        (&json!("document"), &json!(false))
    );
    assert!(shown["can"]
        .as_array()
        .unwrap()
        .contains(&json!("unpublish")));
    let other = object(&note["id"]);
    assert!(other["sharing"].is_null());
    assert!(!other["can"]
        .as_array()
        .unwrap()
        .contains(&json!("unpublish")));
    says_nothing_more(&home, &list);

    let one = json!({ "id": id });
    let asked = home.question("unpublish", one.clone()).await.unwrap();
    let name = shown["name"].as_str().unwrap();
    assert_eq!(
        (asked.title.as_str(), asked.yes),
        (format!("Unpublish “{name}”?").as_str(), "Unpublish")
    );
    let done = home.ask("unpublish", one).await.unwrap();
    assert!(done["object"]["sharing"].is_null(), "{done}");
    let get = json!({"op": "get", "doc_did": document["doc_did"]});
    let after = ask(get).await;
    assert_eq!(
        after["data"]["document"]["latest_published_cid"],
        Value::Null
    );
    let list = home.ask("list", json!({ "id": documents })).await.unwrap();
    assert!(!list.to_string().contains("\"document\""), "{list}");
}

/// Documents reads a text of up to 16 KiB. Library shows a longer one itself.
#[tokio::test]
async fn library_service_offers_documents_only_for_a_text_that_it_reads() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    static LONG: [u8; 16 * 1024 + 1] = [b'a'; 16 * 1024 + 1];
    let row = |size: usize| {
        json!({"uri": home.docs("a.txt"), "name": "a.txt", "kind": "file", "size": size,
            "viewer": "documents", "viewers": [{"id": "documents", "label": "Documents"}]})
    };
    use crate::api::gateway::gateway_library_service::object;
    assert_eq!(object(&row(16 * 1024))["viewers"][0]["id"], "documents");
    let mut space = row(1);
    space["uri"] = json!("localhost://WebSpaces/site/a.txt");
    let space = object(&space);
    assert_eq!(space["viewers"], json!([]));
    assert_eq!(space["viewer"], Value::Null);
    let long = object(&row(16 * 1024 + 1));
    assert_eq!(
        (&long["viewers"], &long["viewer"]),
        (&json!([]), &Value::Null)
    );
    let kept = home.keep(&documents, "long.txt", &LONG).await;
    let refusal = home.hand("show", json!({"id": kept["id"]})).await;
    let refusal = refusal.unwrap_err();
    assert_eq!(refusal.said, "No app in Home opens this kind of file.");
}

/// Home looks in all places, by name and by the words of text files.
#[tokio::test]
async fn library_service_finds_a_file_in_another_folder() {
    let home = Home::new().await;
    let pictures = format!("{}/Pictures", home.root);
    home.keep(&pictures, "Lisbon plan.txt", b"tram and river")
        .await;
    for words in ["lisbon", "tram"] {
        let mut found = json!({});
        for _ in 0..50 {
            let params = json!({"find": words, "max": 10, "fresh": true, "wait": true});
            found = home.ask("list", params).await.unwrap();
            if found["total"] == 1 {
                break;
            }
        }
        let object = &found["objects"][0];
        assert_eq!(
            object["id"],
            format!("{pictures}/Lisbon plan.txt"),
            "{words}: {found}"
        );
        assert_eq!(object["in"]["id"], json!(pictures));
        says_nothing_more(&home, &found);
    }
    for wrong in [
        json!({"find": "a", "id": pictures}),
        json!({"find": "a", "principal_id": "somebody else"}),
    ] {
        assert_eq!(home.ask("list", wrong).await.unwrap_err().why, Why::Invalid);
    }
}

/// What Library's record knows of a published file stands there in words, each
/// time as a time, and nothing from Home's workshop.
#[test]
fn library_service_tells_how_a_published_file_is_kept() {
    use crate::api::gateway::gateway_library_service::{custody_words, status_lines};
    let answer = json!({
        "object": {"uri": "a", "kind": "file", "published": true, "shared": true, "published_cid": "bafy"},
        "published": {
            "published_at": 1_790_000_000, "shared_at": 0,
            "availability": {"status": "repair_needed", "replicas": 2},
            "share_grants": [{}, {}],
        },
    });
    let lines = status_lines(&answer);
    let line = |label: &str| lines.iter().find(|line| line["label"] == label);
    assert_eq!(line("Stored").unwrap()["value"], "Published");
    assert_eq!(line("Availability").unwrap()["value"], "repair needed");
    assert_eq!(line("Repair").unwrap()["value"], "needed");
    assert_eq!(line("Copies").unwrap()["value"], "2");
    assert_eq!(line("Shared with").unwrap()["value"], "2");
    assert_eq!(line("Link").unwrap()["value"], "elastos://bafy");
    assert_eq!(line("Published on").unwrap()["at"], 1_790_000_000_000u64);
    assert!(line("Shared on").is_none() && line("Checked on").is_none());

    let seen = |state: &str, catch_up: &str| {
        custody_words(&json!({
            "acknowledged": 2, "total": 3, "observed_at": "mint", "state": state, "catch_up": catch_up,
        }))
    };
    assert_eq!(seen("whole", "delivered"), None);
    let said = seen("reduced", "delivered").unwrap();
    assert_eq!(
        said,
        "2 of 3 Homes confirmed at mint. The third Home confirmed its share and copy."
    );
    let unknown = seen("reduced", "unknown").unwrap();
    assert!(unknown.ends_with("The latest delivery status is unavailable."));
}

#[test]
fn library_service_passes_on_what_home_says_beside_an_object() {
    use crate::api::gateway::gateway_library_service::beside;
    let moved = json!({"object": {"uri": "a/b"}, "links_left_behind": 2, "stopped_in": ["c/b"]});
    let expected = json!({"links_left": 2, "also": {"a/b": ["c/b"]}});
    assert_eq!(beside(&moved), expected);
    let extracted = json!({"object": {"uri": "a"}, "note": "Two files kept their old names."});
    let expected = json!({"links_left": 0, "note": "Two files kept their old names."});
    assert_eq!(beside(&extracted), expected);
    let shared = json!({"availability": {"note": "Home kept the stored copy."}});
    assert_eq!(beside(&shared)["note"], "Home kept the stored copy.");
}

/// Empty Trash leaves a folder that Home did not finish moving. The question
/// says so, and counts it among nothing that goes.
#[test]
fn library_service_says_which_folder_stays_in_trash() {
    use crate::api::gateway::gateway_library_service::{object, trash_question};
    let part = json!({"uri": "a/.Trash/Trip", "name": "Trip", "metadata": {"part": true}});
    let other = |name: &str| json!({"uri": format!("a/.Trash/{name}"), "name": name});
    assert_eq!(object(&part)["unfinished"], true);
    assert!(object(&other("b"))["unfinished"].is_null());
    let asks = |rows: Vec<Value>| {
        let there = json!({"total": rows.len(), "objects": rows});
        trash_question(&there).map(|question| question.text)
    };
    let ends = "in Trash will be deleted for good. This cannot be undone.";
    let stays = "A folder stays, because Home could not tell whether it is whole. Restore it.";
    assert_eq!(
        asks(vec![other("b"), part.clone()]).unwrap(),
        format!("b. The other item {ends} {stays}")
    );
    assert_eq!(
        asks(vec![other("b"), other("c")]).unwrap(),
        format!("b, c. All 2 items {ends}")
    );
    assert_eq!(asks(vec![part]).unwrap_err().said, stays);
    assert_eq!(asks(Vec::new()).unwrap_err().said, "Trash is empty.");
}

/// Home finishes the one it has in hand and does not begin with the next.
#[tokio::test]
async fn library_service_goes_no_further_when_nobody_waits() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let mut ids = Vec::new();
    for name in ["1", "2", "3"] {
        ids.push(home.keep(&documents, name, b"x").await["id"].take());
    }
    let looks = std::sync::atomic::AtomicUsize::new(0);
    let over = || looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2;
    let params = json!({ "ids": ids });
    let done = answer(&home.state, &home.context, "trash", params, &over).await;
    let Ok(Answer::Done(done)) = done else {
        panic!("{done:?}")
    };
    assert_eq!(done["objects"].as_array().unwrap().len(), 2);
    assert_eq!(home.names(&documents).await, "3");
}

/// Two films are more than one file of Library may be, and the folder with
/// them comes as one file all the same, as Library's page brings it.
#[tokio::test]
async fn library_service_packs_a_folder_that_is_larger_than_one_file() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let film: &[u8] = vec![7; MAX_BODY / 2].leak();
    for name in ["one.mp4", "two.mp4"] {
        home.keep(&documents, name, film).await;
    }
    let packed = home.hand("pack", json!({"ids": [documents], "as": "zip"}));
    let Ok(Hand::Whole { bytes, .. }) = packed.await else {
        panic!("a packed folder")
    };
    assert!(bytes.len() > MAX_BODY && bytes.starts_with(b"PK"));
}

#[tokio::test]
async fn library_service_hands_creator_a_file_that_can_be_listed() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let kept = home.keep(&documents, "report.pdf", b"words").await;
    let creator = |id: &Value| home.hand("show", json!({"id": id, "with": "creator"}));
    let refusal = creator(&kept["id"]).await.unwrap_err();
    assert_eq!(refusal.why, Why::NotFound, "nothing is listed in this Home");
    std::fs::write(
        home.state.data_dir.join("config.toml"),
        "protected_content = true\n",
    )
    .unwrap();
    let shown = Hand::Show {
        target: "creator".into(),
        query: json!({
            "library_uri": kept["id"], "library_name": "report.pdf", "library_revision": kept["revision"],
        }),
    };
    assert_eq!(creator(&kept["id"]).await.unwrap(), shown);
    // Nobody lists another file than the one they looked at.
    let seen = |revision: &Value| {
        let params = json!({"id": kept["id"], "with": "creator", "revision": revision});
        home.hand("show", params)
    };
    assert_eq!(seen(&kept["revision"]).await.unwrap(), shown);
    let changed = seen(&json!("rev:old")).await.unwrap_err();
    assert_eq!(changed.why, Why::Conflict);
    // Home opens the same file for another app as before.
    let folder = home.hand("show", json!({"id": documents, "with": "creator"}));
    assert!(matches!(folder.await, Ok(Hand::Show { target, .. }) if target == "library"));
}

#[tokio::test]
async fn library_service_names_a_picture_only_where_home_shows_one() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let photo = home.keep(&documents, "photo.png", b"first").await;
    assert_eq!(
        (&photo["size"], &photo["media_type"]),
        (&json!(5), &json!("image/png"))
    );
    let name = format!("library:{}", home.docs("photo.png"));
    assert_eq!(photo["picture"], name);
    for other in ["drawing.svg", "words.txt"] {
        let other = home.keep(&documents, other, b"<svg/>").await;
        assert!(other["picture"].is_null(), "{other}");
    }
}

#[tokio::test]
async fn library_service_opens_one_file_and_packs_several() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let kept = home.keep(&documents, "a.txt", b"words").await;
    home.keep(&documents, "b.txt", b"more").await;
    // To read, the app gets the bytes. To change, it gets a right to the file.
    let opened = home.hand("open", json!({"id": kept["id"]})).await.unwrap();
    let whole = Hand::Whole {
        name: "a.txt".into(),
        media_type: "text/plain".into(),
        bytes: Bytes::from_static(b"words"),
    };
    assert_eq!(opened, whole);
    let change = json!({"id": kept["id"], "may_change": true});
    let file = Hand::File {
        id: home.docs("a.txt"),
        name: "a.txt".into(),
        media_type: "text/plain".into(),
        size: 5,
        may_change: true,
    };
    assert_eq!(home.hand("open", change).await.unwrap(), file);
    // Home cannot open a part of a file of this size.
    let large: &[u8] = vec![7; 16 * 1024 * 1024 + 1].leak();
    let film = home.keep(&documents, "film.mp4", large).await;
    let opened = home.hand("open", json!({"id": film["id"]})).await.unwrap();
    let whole = Hand::Whole {
        name: "film.mp4".into(),
        media_type: "video/mp4".into(),
        bytes: Bytes::from_static(large),
    };
    assert!(opened == whole, "another file");
    let folder = home
        .hand("open", json!({ "id": documents }))
        .await
        .unwrap_err();
    assert_eq!(folder.why, Why::Invalid);

    for (kind, ending, start) in [
        ("zip", ".zip", &b"PK"[..]),
        ("tar.gz", ".tar.gz", &[0x1f, 0x8b][..]),
    ] {
        let ids = json!([home.docs("a.txt"), home.docs("b.txt")]);
        let packed = home
            .hand("pack", json!({"ids": ids, "as": kind}))
            .await
            .unwrap();
        let Hand::Whole { name, bytes, .. } = packed else {
            panic!("a packed file")
        };
        assert!(name.ends_with(ending) && bytes.starts_with(start), "{name}");
    }
    assert_eq!(
        home.names(&documents).await,
        "a.txt b.txt film.mp4",
        "nothing stays in the folder"
    );
    assert_eq!(
        home.hand("pack", json!({"ids": [], "as": "zip"}))
            .await
            .unwrap_err()
            .why,
        Why::Invalid
    );
    assert_eq!(
        home.hand("pack", json!({"ids": ["a"], "as": "rar"}))
            .await
            .unwrap_err()
            .why,
        Why::Invalid
    );
}

#[tokio::test]
async fn library_service_names_the_app_for_a_file_and_plays_what_has_none() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    home.keep(&documents, "film.mp4", b"film").await;
    home.keep(&documents, "odd.bin", b"odd").await;
    let film = home
        .hand("show", json!({"id": home.docs("film.mp4")}))
        .await
        .unwrap();
    assert!(matches!(film, Hand::Play { ref media_type, .. } if media_type == "video/mp4"));
    let folder = home.hand("show", json!({ "id": documents })).await.unwrap();
    assert_eq!(
        folder,
        Hand::Show {
            target: "library".into(),
            query: json!({ "uri": documents })
        }
    );
    let odd = home
        .hand("show", json!({"id": home.docs("odd.bin")}))
        .await
        .unwrap_err();
    assert_eq!(
        (odd.why, odd.said.as_str()),
        (Why::NotFound, "No app in Home opens this kind of file.")
    );
    let with = json!({"id": home.docs("film.mp4"), "with": "documents"});
    assert_eq!(
        home.hand("show", with).await.unwrap_err().why,
        Why::NotFound
    );
}

#[tokio::test]
async fn library_service_shares_after_a_question_that_names_the_file() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let kept = home.keep(&documents, "trip.txt", b"words").await;
    let params = json!({"id": kept["id"], "revision": kept["revision"]});
    let asked = home.question("publish", params.clone()).await.unwrap();
    assert_eq!(asked.title, "Share “trip.txt” with your contacts?");
    let says = "Your contacts can get it while your Home is open. It is in “Documents”.";
    assert_eq!((asked.text.as_str(), asked.danger), (says, false));
    let shared = home.ask("publish", params).await.unwrap();
    let object = &shared["object"];
    assert_eq!(
        (&object["shared"], &object["sharing"]),
        (&json!(true), &json!("shared"))
    );
    let link = object["link"].as_str().unwrap();
    assert!(link.starts_with("elastos://"));
    // Whoever has the link gets the bytes, and no address of the folder.
    let opened = home.hand("open", json!({ "id": link })).await.unwrap();
    let Hand::Whole { bytes, .. } = opened else {
        panic!("a file in no folder")
    };
    // What the store of shared files of these tests answers.
    assert_eq!(&bytes[..], b"raw-content-provider-bytes");
    for other in ["elastos://", "elastos://../../x", "elastos://no link"] {
        let refusal = home.hand("open", json!({ "id": other })).await;
        assert_eq!(refusal.unwrap_err().why, Why::NotFound, "{other}");
    }
    assert!(!object["can"]
        .as_array()
        .unwrap()
        .contains(&json!("publish")));
    let refusal = home
        .ask("trash", json!({"id": kept["id"]}))
        .await
        .unwrap_err();
    assert_eq!(refusal.said, "Stop sharing this file before deleting it.");
    let ended = home
        .ask("unpublish", json!({"id": kept["id"]}))
        .await
        .unwrap();
    assert_eq!(ended["object"]["shared"], false);
    assert!(ended["object"]["link"].is_null());
    // Shared again only after Home's question, and with named people never as
    // with all contacts.
    let again = home.ask("repair", json!({"id": kept["id"]})).await;
    assert_eq!(again.unwrap_err().said, "This file is not shared any more.");
    let one = json!({"id": kept["id"], "with": ["person:contact:ada"]});
    assert!(home.ask("share", one).await.is_err());
    let now = home.ask("look", json!({"id": kept["id"]})).await.unwrap();
    assert_eq!(now["object"]["shared"], false, "{now}");
    let many = json!({"ids": [kept["id"], home.docs("nowhere")]});
    let gone = home.question("publish", many).await.unwrap_err();
    assert_eq!(gone.why, Why::NotFound);
}

#[tokio::test]
async fn library_service_tells_what_changed_since_an_event() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let stamp = || crate::library::library_event_stamp(&home.state.data_dir, &home.root);
    let empty = stamp();
    home.keep(&documents, "a.txt", b"1").await;
    let first = home.ask("changes", json!({"since": 0})).await.unwrap();
    assert_eq!(first["changed"], true);
    // An open Home looks at this alone, and tells the apps.
    let stamped = stamp();
    assert!(stamped != empty && stamped == stamp());
    let since = |answer: &Value| json!({"since": answer["at"]});
    let nothing = home.ask("changes", since(&first)).await.unwrap();
    assert_eq!(nothing, json!({"at": first["at"], "changed": []}));
    home.ask("rename", json!({"id": home.docs("a.txt"), "name": "b.txt"}))
        .await
        .unwrap();
    assert_ne!(stamp(), stamped);
    let after = home.ask("changes", since(&first)).await.unwrap();
    let changed = after["changed"].as_array().unwrap();
    assert!(
        changed.contains(&json!(home.docs("a.txt")))
            && changed.contains(&json!(home.docs("b.txt")))
    );
}

#[tokio::test]
async fn library_service_refuses_every_other_name_and_every_field_it_does_not_know() {
    let home = Home::new().await;
    for name in ["", "write", "roots", "delete_permanently", "buy"] {
        let refusal = home.ask(name, json!({})).await.unwrap_err();
        assert_eq!(refusal.said, "Home has no such operation", "{name}");
        assert_eq!(refusal.why, Why::NotFound);
        let refusal = home.question(name, json!({"id": home.root})).await;
        assert_eq!(refusal.unwrap_err().why, Why::NotFound, "{name}");
    }
    for (name, kind) in operations(Service::Library) {
        let params = json!({"id": home.docs("a"), "session": "x"});
        let refusal = home.ask(name, params.clone()).await.unwrap_err();
        // The process that runs the app does `keep`, with the file it holds.
        let why = match *name {
            "keep" => Why::Denied,
            _ => Why::Invalid,
        };
        assert_eq!(refusal.why, why, "{name}");
        if *kind == Kind::HomeAsks {
            let refusal = home.question(name, params).await.unwrap_err();
            assert_eq!(refusal.why, Why::Invalid, "{name}");
        }
    }
}

#[tokio::test]
async fn library_service_asks_once_for_many_and_names_whom_they_go_to() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let mut ids = Vec::new();
    for name in ["1", "2", "3", "4", "5", "6", "7"] {
        ids.push(home.keep(&documents, name, b"x").await["id"].take());
    }
    let asked = home
        .question("delete", json!({ "ids": ids }))
        .await
        .unwrap();
    assert_eq!(asked.title, "Delete 7 items for good?");
    assert_eq!(
        asked.text,
        "1, 2, 3, 4, 5 and 2 more. They cannot be restored."
    );
    assert_eq!((asked.yes, asked.danger), ("Delete", true));
    let share = json!({"id": ids[0], "with": ["contact:1", "contact:2"]});
    let nobody = home.question("share", share.clone()).await.unwrap_err();
    assert_eq!(nobody.why, Why::Invalid);
    let people = ["Ada".to_string(), "Ben".to_string()];
    let asked = question(&home.state, &home.context, "share", share, &people)
        .await
        .unwrap();
    assert_eq!(asked.title, "Share “1”?");
    assert_eq!(
        asked.text,
        "With Ada, Ben. These contacts can get it while your Home is open. It is in “Documents”."
    );
}

/// Two files can have the same name. The question says which one it is about,
/// also in Trash, and also when its folder is gone since then.
#[tokio::test]
async fn library_service_asks_with_the_folder_of_the_file() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    let mut trashed = Vec::new();
    for folder in ["Taxes", "Letters"] {
        let made = json!({"in": documents, "name": folder});
        home.ask("make-folder", made).await.unwrap();
        let folder_id = home.docs(folder);
        let kept = home.keep(&folder_id, "a.txt", folder.as_bytes()).await;
        let one = json!({"id": kept["id"]});
        let asked = home.question("publish", one.clone()).await.unwrap();
        assert_eq!(asked.title, "Share “a.txt” with your contacts?");
        let place = format!(" It is in “{folder}”.");
        assert!(asked.text.ends_with(&place), "{}", asked.text);
        let gone = home.ask("trash", one).await.unwrap();
        trashed.push((folder, gone["object"]["id"].clone()));
    }
    let letters = json!({"id": home.docs("Letters")});
    home.ask("trash", letters).await.unwrap();
    for (folder, id) in trashed {
        let asked = home.question("delete", json!({ "id": id })).await.unwrap();
        let says = format!("It cannot be restored. It was in “{folder}”.");
        assert_eq!(asked.text, says);
    }
    // What lies in no folder is in Home itself.
    let loose = home.keep(&home.root, "loose.txt", b"x").await;
    let asked = home.question("publish", json!({"id": loose["id"]})).await;
    let asked = asked.unwrap();
    assert!(asked.text.ends_with(" It is in “Home”."), "{}", asked.text);
}

#[tokio::test]
async fn library_service_gives_homes_own_page_a_film_and_nothing_else() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    home.keep(&documents, "film.mp4", b"a film").await;
    home.keep(&documents, "page.html", b"<p>").await;
    let app = gateway_router(home.state.clone());
    let own =
        issue_home_launch_token_with_context(&home.state.data_dir, HOME_CAPSULE_ID, &home.context)
            .unwrap();
    let library = issue_home_projection_launch_token_with_context(
        &home.state.data_dir,
        LIBRARY_CAPSULE_ID,
        LIBRARY_CAPSULE_ID,
        &home.context,
    )
    .unwrap();
    let film = |name: &str, token: String| {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/apps/home/film")
            .header("x-elastos-home-token", token)
            .body(Body::from(json!({"uri": home.docs(name)}).to_string()))
            .unwrap();
        app.clone().oneshot(request)
    };
    let answer = film("film.mp4", own.clone()).await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(answer.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"a film");
    let page = film("page.html", own.clone()).await.unwrap();
    assert_eq!(page.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let nothing = film("nowhere.mp4", own).await.unwrap();
    assert_eq!(nothing.status(), StatusCode::NOT_FOUND);
    // An app's own launch is not the authority of Home's page.
    let refused = film("film.mp4", library).await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn library_service_shows_photos_by_time_in_the_order_that_home_named() {
    let home = Home::new().await;
    let months = home.ask("photo-months", json!({})).await.unwrap();
    for word in ["at", "made", "total", "waiting", "looked", "can_draw"] {
        assert!(!months[word].is_null(), "{word}: {months}");
    }
    let at = months["at"].as_u64().unwrap();
    let asked = json!({"at": at, "from": 0, "max": 500});
    let part = home.ask("photos", asked).await.unwrap();
    assert_eq!(part["at"], at);
    assert_eq!(part["total"], months["total"]);
    assert!(part["photos"].is_array());
    let older = home.ask("photos", json!({"at": at + 1_000})).await;
    assert_eq!(older.unwrap_err().why, Why::Conflict);
}

/// The sheet is Home's own, for one file that Home can open. It names nobody.
#[tokio::test]
async fn library_service_opens_homes_sheet_for_one_file() {
    let home = Home::new().await;
    let documents = format!("{}/Documents", home.root);
    home.keep(&documents, "letter.txt", b"dear Ada").await;
    let id = home.docs("letter.txt");
    let hand = home.hand("share-with", json!({ "id": id })).await.unwrap();
    assert_eq!(hand, Hand::ShareWith { id });
    let folder = home.hand("share-with", json!({ "id": documents })).await;
    let refusal = folder.unwrap_err();
    assert_eq!(refusal.why, Why::Invalid);
    assert_eq!(refusal.said, "Only a file can be shared with one person.");
    let gone = home.hand("share-with", json!({"id": home.docs("gone.txt")}));
    assert_eq!(gone.await.unwrap_err().why, Why::NotFound);
}

/// A Home without a connection says that, and not that a second try helps.
#[tokio::test]
async fn homes_sheet_says_when_a_home_has_no_connection() {
    let mut home = Home::new().await;
    home.state.collaboration_discovery_service = None;
    let documents = format!("{}/Documents", home.root);
    home.keep(&documents, "letter.txt", b"dear Ada").await;
    let id = home.docs("letter.txt");
    let sheet = super::super::gateway_share_person::look(&home.state, &home.context, &id).await;
    let cannot = sheet.unwrap()["cannot"].take();
    let said = cannot.as_str().unwrap_or_default();
    let starts = "This Home is not connected to other Homes now.";
    assert!(said.starts_with(starts), "{cannot}");
}

/// A press on Open in Chat opens the file that Chat kept. Home says beside
/// that notice which app shows the file, for the Chat of this release alone.
#[tokio::test]
async fn a_file_that_chat_opens_comes_with_the_app_that_shows_it() {
    use crate::api::home_door;
    let home = Home::new().await;
    let data = home.state.data_dir.clone();
    let documents = format!("{}/Documents", home.root);
    home.keep(&documents, "film.mp4", b"film").await;
    home.keep(&documents, "game.gba", b"game").await;
    home.keep(&documents, "odd.bin", b"odd").await;
    let (film, game) = (home.docs("film.mp4"), home.docs("game.gba"));
    let opens = |id: &str| {
        let start = json!({"objectUri": id, "action": "open"});
        json!({"open_app": {"app": "library", "start": start}})
    };
    let more = json!({"objectUri": film, "action": "open", "uri": documents});
    let others = [
        json!({"copy": "words"}),
        json!({"open_app": {"app": "library", "start": {"uri": documents}}}),
        json!({"open_app": {"app": "library", "start": more}}),
        json!({"open_app": {"app": "notes", "start": {"objectUri": film, "action": "open"}}}),
        opens(&documents),
        opens(&home.docs("odd.bin")),
        opens(&home.docs("gone.mp4")),
    ];
    let mut notices = vec![opens(&film), opens(&game)];
    notices.extend(others.iter().cloned());
    let view = json!({"revision": 3, "windows": [], "notices": notices, "pictures": []});
    let told = view.clone();
    let routes = Router::new()
        .route(
            "/api/auth/attach",
            post(|| async { AxumJson(json!({"token": "screen"})) }),
        )
        .route(
            "/api/residents/screen/view",
            get(move || async move { AxumJson(told) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    super::home_system::write_frame_coords(&data, &url, "secret");
    let _door = home_door::host(&data, home.state.provider_registry.clone().unwrap());
    let router = gateway_router(home.state.clone());
    home_door::record_release_launch(&data, "chat-1", CHAT_ROOM_CAPSULE_ID, &home.context);
    home_door::record_release_launch(&data, "other-1", "assistant", &home.context);
    let look = async |app: &str, run: &str| {
        let token = issue_home_projection_launch_token_with_context(&data, app, app, &home.context);
        let request = test_browser_request("localhost:61180", "null")
            .uri(format!("/api/apps/{app}/screen/view?run={run}&now=true"))
            .header("x-elastos-home-token", token.unwrap())
            .body(Body::empty())
            .unwrap();
        let answer = router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(answer.headers()[CACHE_CONTROL], "no-store");
        let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await;
        serde_json::from_slice::<Value>(&bytes.unwrap()).unwrap()
    };

    let mut wanted = view.clone();
    wanted["notices"][0]["home_opens"] =
        json!({"library": film, "name": "film.mp4", "media_type": "video/mp4"});
    let Hand::Show { target, query } = home.hand("show", json!({"id": game})).await.unwrap() else {
        panic!("an app shows a game")
    };
    wanted["notices"][1]["home_opens"] = json!({"library": game, "viewer": target, "start": query});
    assert_eq!(look(CHAT_ROOM_CAPSULE_ID, "chat-1").await, wanted);
    // Another app, and a run that Home did not open as its own Chat.
    assert_eq!(look("assistant", "other-1").await, view);
    assert_eq!(look(CHAT_ROOM_CAPSULE_ID, "other-1").await, view);
    assert_eq!(look(CHAT_ROOM_CAPSULE_ID, "unknown").await, view);
    server.abort();
}
