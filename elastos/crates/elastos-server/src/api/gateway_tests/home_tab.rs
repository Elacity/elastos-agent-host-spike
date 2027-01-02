//! The five apps that open in a browser tab: what a launch gives them, what Home
//! and the tab hear of each other, and that each tab stays with its one item.

use super::*;
use crate::file_viewer::FILE_VIEWER_APP;

const HERE: &str = "http://localhost:61180";
const TAB: &str = "/api/apps/home/tab";
const OPENED: &str = "/api/viewers/file-viewer/opened-file";
const PLAYER: &str = "elacity-player";
const READER: &str = "elacity-reader";

struct Place {
    dir: tempfile::TempDir,
    app: Router,
    owner: TestPasskeyAuthority,
    home: String,
}

async fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let config = "dev_mode = true\nprotected_content = true\n";
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    for (name, manifest) in [
        (
            FILE_VIEWER_APP,
            include_str!("../../../../../../capsules/file-viewer/capsule.json"),
        ),
        (
            PLAYER,
            include_str!("../../../../../../capsules/elacity-player/capsule.json"),
        ),
        (
            READER,
            include_str!("../../../../../../capsules/elacity-reader/capsule.json"),
        ),
        (
            "creator",
            include_str!("../../../../../../capsules/creator/capsule.json"),
        ),
        (
            "custody",
            include_str!("../../../../../../capsules/custody/capsule.json"),
        ),
    ] {
        activate_test_capsule(dir.path(), name);
        let folder = dir.path().join("capsules").join(name);
        std::fs::create_dir_all(folder.join("browser")).unwrap();
        std::fs::write(folder.join("capsule.json"), manifest).unwrap();
        std::fs::write(folder.join("browser/index.html"), "<main></main>").unwrap();
    }
    // Home offers Custody only where the computer may keep keys for others.
    crate::host_trust::seed_for_test(dir.path(), true);
    let owner = passkey_authority_with_name(dir.path(), Some("admin"));
    let home = app_token_for_authority(dir.path(), HOME_CAPSULE_ID, &owner);
    Place {
        dir,
        app,
        owner,
        home,
    }
}

impl Place {
    async fn ask(
        &self,
        method: &str,
        path: &str,
        origin: &'static str,
        token: Option<&str>,
        body: &Value,
    ) -> (StatusCode, Value) {
        let mut request = test_browser_request("localhost:61180", origin)
            .method(method)
            .uri(path)
            .header(CONTENT_TYPE, "application/json");
        if let Some(token) = token {
            request = request.header("x-elastos-home-token", token);
        }
        let body = match method {
            "GET" => Body::empty(),
            _ => Body::from(body.to_string()),
        };
        let answer = self.app.clone().oneshot(request.body(body).unwrap());
        let answer = answer.await.unwrap();
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX);
        let bytes = bytes.await.unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(json!(text)),
        )
    }

    async fn launch(&self, target: &str, query: Value) -> (StatusCode, Value) {
        let body = json!({"target": target, "query": query, "source": "Library"});
        let path = "/api/apps/home/launch";
        self.ask("POST", path, HERE, Some(&self.home), &body).await
    }

    async fn open(&self, target: &str, query: Value) -> String {
        let (status, launched) = self.launch(target, query).await;
        assert_eq!(status, StatusCode::OK, "{launched}");
        assert_eq!(launched["destination"], "tab", "{launched}");
        // No window can be made of it, and no address has the right in it.
        assert_eq!(
            (&launched["attach_kind"], &launched["route"]),
            (&json!("tab"), &json!("")),
            "{launched}"
        );
        launched["opening"].as_str().unwrap().to_string()
    }

    /// The page in the tab. It has no origin, and its opening is all it has.
    async fn tab(&self, opening: &str, action: &str, more: Value) -> (StatusCode, Value) {
        let body = said(opening, action, more);
        self.ask("POST", TAB, "null", Some(opening), &body).await
    }

    async fn home(&self, opening: &str, action: &str, more: Value) -> Value {
        let body = said(opening, action, more);
        let (status, told) = self.ask("POST", TAB, HERE, Some(&self.home), &body).await;
        assert_eq!(status, StatusCode::OK, "{told}");
        told
    }

    async fn start(&self, opening: &str) -> Value {
        let (status, told) = self.tab(opening, "start", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{told}");
        told
    }

    async fn ready(&self, opening: &str) -> String {
        let visit = self.start(opening).await["visit"]
            .as_str()
            .unwrap()
            .to_string();
        let (_, told) = self.tab(opening, "ready", json!({ "visit": visit })).await;
        assert_eq!(told["status"], "ready", "{told}");
        visit
    }

    fn keep(&self, name: &str, bytes: &[u8]) -> String {
        let root = crate::auth::principal_localhost_root(&self.owner.principal_id);
        let uri = format!("{root}/{name}");
        let dir = self.dir.path();
        let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
        let who = &self.owner.principal_id;
        crate::auth::write_principal_root_object(dir, who, &root, &uri, &path, bytes).unwrap();
        uri
    }
}

fn said(opening: &str, action: &str, more: Value) -> Value {
    let mut body = json!({"opening": opening, "action": action});
    let more = more.as_object().unwrap().clone();
    body.as_object_mut().unwrap().extend(more);
    body
}

#[tokio::test]
async fn exactly_five_apps_open_in_a_tab_and_a_viewer_only_with_its_item() {
    let place = place().await;
    let rent = place.keep("Documents/Rent.pdf", b"%PDF-1.7 rent");
    let mint = "ab".repeat(32);
    let file = json!({"library_uri": rent, "library_name": "Rent.pdf", "library_revision": "r1"});
    for (app, query, start) in [
        ("creator", json!({}), json!({})),
        ("creator", file.clone(), file),
        ("custody", json!({}), json!({})),
        (PLAYER, json!({"mint_id": mint}), json!({"mint_id": mint})),
        (READER, json!({"mint_id": mint}), json!({"mint_id": mint})),
        (
            FILE_VIEWER_APP,
            json!({"objectUri": rent}),
            json!({"file": "Rent.pdf"}),
        ),
    ] {
        let opening = place.open(app, query).await;
        let safe = |sign: char| sign.is_ascii_alphanumeric() || "-_".contains(sign);
        assert!(opening.len() > 40 && opening.chars().all(safe), "{opening}");
        let told = place.start(&opening).await;
        assert_eq!(told["target"], app);
        assert_eq!(told["start"], start, "{app}");
        assert_eq!(
            (&told["status"], &told["source"]),
            (&json!("pending"), &json!("Library"))
        );
        assert_eq!(told["acknowledged"], false);
    }
    // Nothing to show is no tab, and the person hears where the items are.
    for (viewer, mint) in [(PLAYER, ""), (READER, "not a purchase")] {
        let (status, told) = place.launch(viewer, json!({"mint_id": mint})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{told}");
        assert_eq!(told["error"], "Open a film or a book from Library.");
    }
    let (status, told) = place.launch(FILE_VIEWER_APP, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(told["error"], "Open a file from Library.");
    let (status, _) = place.launch("no-such-app", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The list of Home says it before anything starts, and shows no viewer.
    let (_, summary) = place
        .ask(
            "GET",
            "/api/apps/home/summary",
            HERE,
            Some(&place.home),
            &json!({}),
        )
        .await;
    let targets = summary["targets"].as_array().unwrap();
    let of = |name: &str| targets.iter().find(|it| it["target"] == name);
    assert_eq!(of("creator").unwrap()["destination"], "tab");
    for target in targets {
        let tab = ["creator", "custody"].contains(&target["target"].as_str().unwrap());
        assert_eq!(target["destination"] == "tab", tab, "{target}");
    }
    for viewer in [PLAYER, READER, FILE_VIEWER_APP] {
        assert!(of(viewer).is_none(), "{viewer}");
    }
}

#[tokio::test]
async fn home_and_the_tab_hear_what_became_of_one_opening() {
    let place = place().await;
    let opening = place.open("creator", json!({})).await;
    let status = |told: &Value| (told["status"].clone(), told["acknowledged"].clone());
    let is = |status: &str, known: bool| (json!(status), json!(known));
    assert_eq!(
        status(&place.home(&opening, "status", json!({})).await),
        is("pending", false)
    );

    let visit = place.ready(&opening).await;
    assert_eq!(
        status(&place.home(&opening, "status", json!({})).await),
        is("ready", true)
    );
    // It won: a press on Try again that comes later opens no second one.
    let late = place.home(&opening, "retry", json!({})).await;
    assert!(
        late["next"].is_null() && late["status"] == "ready",
        "{late}"
    );

    // The page is loaded again, or the link is opened twice: the newest counts.
    let (_, left) = place.tab(&opening, "leave", json!({"visit": visit})).await;
    assert_eq!(left["status"], "ready");
    let again = place.ready(&opening).await;
    assert_ne!(again, visit);
    for action in ["status", "ready", "failed", "leave", "done", "request"] {
        let (_, told) = place.tab(&opening, action, json!({"visit": visit})).await;
        assert_eq!(told["status"], "ended", "{action} of the page before");
        assert_eq!(told["elsewhere"], "open", "it hears that another has it");
    }
    // The second tab closes, and the page before may take the item back.
    let (_, _) = place.tab(&opening, "leave", json!({"visit": again})).await;
    let (_, told) = place.tab(&opening, "status", json!({"visit": visit})).await;
    assert_eq!(told["elsewhere"], "left");
    let (_, told) = place.tab(&opening, "status", json!({"visit": again})).await;
    assert!(told["elsewhere"].is_null(), "{told}");
    assert_eq!(
        status(&place.home(&opening, "status", json!({})).await),
        is("ready", true)
    );

    // The way back is told once it is known, and nothing goes on after it.
    let choice = json!({"target": "marketplace", "listing_uri": "elastos://listing/1"});
    let done = json!({"visit": again, "choice": {"target": "browser"}});
    let (refused, _) = place.tab(&opening, "done", done).await;
    assert_eq!(refused, StatusCode::BAD_REQUEST);
    let done = json!({"visit": again, "choice": choice});
    let (_, told) = place.tab(&opening, "done", done).await;
    assert_eq!(told["status"], "ended");
    let told = place.home(&opening, "status", json!({})).await;
    assert_eq!(
        (status(&told), &told["choice"]),
        (is("ended", true), &choice)
    );
    let (_, told) = place.tab(&opening, "start", json!({})).await;
    assert!(
        told["status"] == "ended" && told["start"].is_null() && told["elsewhere"].is_null(),
        "{told}"
    );
}

/// The page in the tab has no origin. Its browser gives it an answer only when Home names it in the header.
#[cfg(unix)]
#[tokio::test]
async fn a_tab_hears_that_home_is_locked_and_nobody_else_does() {
    let place = place().await;
    let (played, over) = (
        place.open("creator", json!({})).await,
        place.open("creator", json!({})).await,
    );
    let visit = place.ready(&played).await;
    place.home(&over, "cancel", json!({})).await;
    crate::auth::archive_custody::unlock_fixture(place.dir.path());
    let ask = |name: Option<String>, visit: String| {
        let mut request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri(TAB)
            .header(CONTENT_TYPE, "application/json");
        let body = said(
            name.as_deref().unwrap_or("tab-made-up"),
            "status",
            json!({ "visit": visit }),
        );
        if let Some(name) = name {
            request = request.header("x-elastos-home-token", name);
        }
        let answer =
            (place.app.clone()).oneshot(request.body(Body::from(body.to_string())).unwrap());
        async move {
            let answer = answer.await.unwrap();
            let readable = answer.headers().contains_key("access-control-allow-origin");
            let status = answer.status();
            let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .unwrap();
            let told: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            (status, readable, told["status"].clone())
        }
    };
    let ended = (StatusCode::OK, true, json!("ended"));
    let open = ask(Some(played.clone()), visit.clone()).await;
    assert_eq!(open, (StatusCode::OK, true, json!("ready")));
    assert_eq!(ask(Some(over.clone()), visit.clone()).await, ended);

    crate::HomeKeyVault::lock(place.dir.path());
    let locked = ask(Some(played), visit.clone()).await;
    assert_eq!(locked, (StatusCode::LOCKED, true, Value::Null));
    // Who has no opening learns nothing about the lock: these hear the same as before it.
    assert_eq!(ask(Some(over), visit.clone()).await, ended);
    assert_eq!(ask(Some("tab-made-up".into()), visit.clone()).await, ended);
    let (_, readable, _) = ask(None, visit).await;
    assert!(!readable, "a page without a name may not read the answer");
}

#[tokio::test]
async fn trying_again_retires_the_first_link_and_a_lost_answer_is_the_same_again() {
    let place = place().await;
    let mint = "cd".repeat(32);
    let first = place.open(READER, json!({"mint_id": mint})).await;
    let visit = place.start(&first).await["visit"].clone();
    let (_, told) = place.tab(&first, "failed", json!({"visit": visit})).await;
    assert_eq!(told["status"], "failed");

    let told = place.home(&first, "retry", json!({})).await;
    let next = &told["next"];
    assert_eq!(
        (
            &told["status"],
            &next["destination"],
            &next["target"],
            &next["title"]
        ),
        (
            &json!("ended"),
            &json!("tab"),
            &json!(READER),
            &json!("Elacity Reader")
        )
    );
    let second = next["opening"].as_str().unwrap().to_string();
    assert_ne!(first, second);
    assert_eq!(place.home(&first, "retry", json!({})).await["next"], *next);
    // The first one opens nothing any more; the next has the same item.
    let (_, old) = place.tab(&first, "start", json!({})).await;
    assert_eq!(old["status"], "ended");
    assert_eq!(
        place.start(&second).await["start"],
        json!({"mint_id": mint})
    );

    // Cancel by the name that Home still has ends what came after it too.
    place.home(&first, "cancel", json!({})).await;
    let (_, told) = place.tab(&second, "ready", json!({})).await;
    assert_eq!(told["status"], "ended");
}

#[tokio::test]
async fn nobody_speaks_for_a_tab_but_its_own_page_and_home_of_the_same_person() {
    let place = place().await;
    let opening = place.open("custody", json!({})).await;
    let other = place.open("creator", json!({})).await;
    let start = said(&opening, "start", json!({}));

    // Another tab, a page with an ordinary launch, and one that made up the note.
    for token in [other.as_str(), "tab-made-up", &place.home] {
        let (status, told) = place.ask("POST", TAB, "null", Some(token), &start).await;
        assert!(
            status == StatusCode::FORBIDDEN || told["status"] == "ended",
            "{told}"
        );
        assert!(told["start"].is_null() && told["visit"].is_null(), "{told}");
    }
    let noted = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri(TAB)
        .header("x-elastos-home-token", &other)
        .header("x-elastos-tab-opening", &opening)
        .body(Body::from(start.to_string()))
        .unwrap();
    let noted = place.app.clone().oneshot(noted).await.unwrap();
    assert_eq!(noted.status(), StatusCode::FORBIDDEN);
    let (status, _) = place
        .ask("POST", TAB, "https://evil.example", Some(&opening), &start)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Somebody else at this Home, with a session of their own.
    let bo = passkey_authority_with_name(place.dir.path(), Some("bo"));
    let bo = app_token_for_authority(place.dir.path(), HOME_CAPSULE_ID, &bo);
    for action in ["status", "cancel", "retry"] {
        let body = said(&opening, action, json!({}));
        let (_, told) = place.ask("POST", TAB, HERE, Some(&bo), &body).await;
        assert!(
            told["status"] == "ended" && told["next"].is_null(),
            "{action} {told}"
        );
    }
    assert_eq!(
        place.home(&opening, "status", json!({})).await["status"],
        "pending"
    );

    // The name stands for one app's launch: what that may not, the tab may not.
    let (status, _) = place
        .ask("GET", OPENED, "null", Some(&opening), &json!({}))
        .await;
    assert!(status.is_client_error(), "{status}");
    let (status, _) = place
        .ask(
            "GET",
            "/api/apps/home/summary",
            "null",
            Some(&opening),
            &json!({}),
        )
        .await;
    assert!(status.is_client_error(), "{status}");
}

#[tokio::test]
async fn two_files_in_two_tabs_stay_apart_and_a_changed_one_says_so() {
    let place = place().await;
    let content = format!("{OPENED}/content");
    let rent = place.keep("Documents/A/Plan.pdf", b"%PDF-1.7 rent");
    let bank = place.keep("Documents/B/Plan.pdf", b"%PDF-1.7 bank!");
    let first = place
        .open(FILE_VIEWER_APP, json!({"objectUri": rent}))
        .await;
    let second = place
        .open(FILE_VIEWER_APP, json!({"objectUri": bank}))
        .await;
    let read = |path: String, opening: String| {
        let place = &place;
        async move {
            place
                .ask("GET", &path, "null", Some(&opening), &json!({}))
                .await
        }
    };
    for (opening, bytes) in [
        (&first, "%PDF-1.7 rent"),
        (&second, "%PDF-1.7 bank!"),
        (&first, "%PDF-1.7 rent"),
    ] {
        let (status, about) = read(OPENED.into(), opening.clone()).await;
        assert_eq!(
            (status, &about["name"]),
            (StatusCode::OK, &json!("Plan.pdf"))
        );
        assert_eq!(about["size"], bytes.len());
        assert_eq!(read(content.clone(), opening.clone()).await.1, bytes);
    }

    // Home hands on what the tab shows, and nothing newer under the same name.
    let visit = place.ready(&first).await;
    let outside = json!({"visit": visit, "operation": "home:open-outside"});
    let (status, told) = place.tab(&first, "request", outside.clone()).await;
    assert_eq!(
        (status, &told["status"]),
        (StatusCode::OK, &json!("ready")),
        "{told}"
    );
    assert_eq!(
        place.home(&first, "status", json!({})).await["asks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Home's sheet gets those bytes, for that question and for its person.
    let ask = told["ask"].as_str().unwrap().to_string();
    let copy =
        |opening: &str, ask: &str| format!("/api/apps/home/tab/copy?opening={opening}&ask={ask}");
    let empty = json!({});
    let home = Some(place.home.as_str());
    let (status, bytes) = place
        .ask("GET", &copy(&first, &ask), HERE, home, &empty)
        .await;
    assert_eq!((status, bytes), (StatusCode::OK, json!("%PDF-1.7 rent")));
    for (path, origin, token) in [
        (copy(&first, "other"), HERE, home),
        (copy(&second, &ask), HERE, home),
        (copy(&first, &ask), "null", Some(first.as_str())),
        (copy(&first, &ask), "null", home),
    ] {
        let (status, _) = place.ask("GET", &path, origin, token, &empty).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    place.keep("Documents/A/Plan.pdf", b"%PDF-1.7 a longer rent");
    let (status, _) = place
        .ask("GET", &copy(&first, &ask), HERE, home, &empty)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    for path in [OPENED.to_string(), content.clone()] {
        assert_eq!(read(path, first.clone()).await.0, StatusCode::CONFLICT);
    }
    let (status, _) = place.tab(&first, "request", outside.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        read(content.clone(), second.clone()).await.0,
        StatusCode::OK
    );
    let root = place.dir.path();
    let path = elastos_common::localhost::rooted_localhost_fs_path(root, &rent).unwrap();
    std::fs::remove_file(path).unwrap();
    let (status, _) = place.tab(&first, "request", outside).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(read(content, first).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_launch_of_a_viewer_opens_reads_and_closes_its_own_purchase_only() {
    let place = place().await;
    let refused = "home launch token is not authorized for this viewer";
    let [one, two] = ["1a".repeat(32), "2b".repeat(32)];
    for viewer in [PLAYER, READER] {
        let first = place.open(viewer, json!({"mint_id": one})).await;
        let second = place.open(viewer, json!({"mint_id": two})).await;
        // The same purchase once more, in a tab beside the first.
        let beside = place.open(viewer, json!({"mint_id": one})).await;
        for (launch, own, other) in [
            (&first, &one, &two),
            (&second, &two, &one),
            (&beside, &one, &two),
            (&first, &one, &two),
        ] {
            for op in ["open_viewer", "read_viewer", "close_viewer"] {
                let path = format!("/api/provider/object/{op}");
                let ask = |mint: Value| {
                    let mut body = json!({"viewer_session_handle": "00".repeat(32)});
                    if op == "open_viewer" {
                        body = json!({});
                    }
                    body["mint_id"] = mint;
                    body
                };
                for bad in [
                    json!(other),
                    json!(own.to_uppercase()),
                    Value::Null,
                    json!([own]),
                ] {
                    let (status, said) = place
                        .ask("POST", &path, "null", Some(launch), &ask(bad))
                        .await;
                    let denied = (StatusCode::FORBIDDEN, json!(refused));
                    assert_eq!((status, said), denied, "{viewer} {op}");
                }
                // Its own one reaches the Runtime, which knows of no purchase here.
                let (status, said) = place
                    .ask("POST", &path, "null", Some(launch), &ask(json!(own)))
                    .await;
                assert_eq!(
                    (status, &said["status"]),
                    (StatusCode::OK, &json!("error")),
                    "{said}"
                );
                assert_ne!(said["message"], refused);
            }
        }
        // A launch without a purchase has none to open.
        let empty = app_token_for_authority(place.dir.path(), viewer, &place.owner);
        let body = json!({"mint_id": one});
        let path = "/api/provider/object/open_viewer";
        let (status, _) = place.ask("POST", path, "null", Some(&empty), &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Who leaves gives back what was open, also after the tab has ended.
        let visit = place.ready(&first).await;
        place
            .tab(&first, "done", json!({"visit": visit, "choice": "done"}))
            .await;
        let body = json!({"mint_id": one, "viewer_session_handle": "00".repeat(32)});
        let path = "/api/provider/object/close_viewer";
        let (status, _) = place.ask("POST", path, "null", Some(&first), &body).await;
        assert_eq!(status, StatusCode::OK);
        let path = "/api/provider/object/read_viewer";
        let (status, _) = place.ask("POST", path, "null", Some(&first), &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn home_answers_what_a_tab_asks_once_and_for_that_tab() {
    let place = place().await;
    let opening = place.open("custody", json!({})).await;
    let visit = place.ready(&opening).await;
    let with = |more: Value| {
        let mut all = json!({ "visit": visit });
        all.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        all
    };
    let step = json!({"operation": "home:passkey", "step": "custody.pool.install", "request": {"pool": "a"}});
    let (_, asked) = place.tab(&opening, "request", with(step.clone())).await;
    // Pressed twice, it is one question.
    let (_, twice) = place.tab(&opening, "request", with(step.clone())).await;
    assert_eq!(asked["ask"], twice["ask"]);
    let seen = place.home(&opening, "status", json!({})).await["asks"].clone();
    assert_eq!(seen, json!([{"id": asked["ask"], "wish": step}]));

    let answer = json!({"ask": asked["ask"], "ok": true, "result": {"step_up_token": "proof"}});
    place.home(&opening, "answer", answer.clone()).await;
    assert!(place.home(&opening, "status", json!({})).await["asks"].is_null());
    let body = said(&opening, "answer", answer);
    let (status, _) = place.ask("POST", TAB, HERE, Some(&place.home), &body).await;
    assert_eq!(status, StatusCode::CONFLICT, "one question has one answer");
    // The tab cannot answer itself.
    let (status, _) = place
        .tab(&opening, "answer", with(json!({"ok": true})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, told) = place.tab(&opening, "status", with(json!({}))).await;
    let result = json!([{"ask": asked["ask"], "ok": true, "result": {"step_up_token": "proof"}}]);
    assert_eq!(told["answers"], result);
    let (_, told) = place.tab(&opening, "status", with(json!({}))).await;
    assert!(told["answers"].is_null(), "each answer comes once: {told}");

    // A no carries nothing, and a question that was taken back has no answer.
    let (_, asked) = place.tab(&opening, "request", with(step.clone())).await;
    let no = json!({"ask": asked["ask"], "ok": false, "result": {"step_up_token": "proof"}});
    place.home(&opening, "answer", no).await;
    let (_, told) = place.tab(&opening, "status", with(json!({}))).await;
    assert_eq!(told["answers"], json!([{"ask": asked["ask"], "ok": false}]));
    let (_, asked) = place.tab(&opening, "request", with(step.clone())).await;
    place
        .tab(&opening, "take_back", with(json!({"ask": asked["ask"]})))
        .await;
    let body = said(&opening, "answer", json!({"ask": asked["ask"], "ok": true}));
    let (status, _) = place.ask("POST", TAB, HERE, Some(&place.home), &body).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // The passkey page of Home has the launch for exactly the step that waits.
    let context = require_home_launch_token_context(
        place.dir.path(),
        &{
            let mut headers = HeaderMap::new();
            headers.insert("x-elastos-home-token", place.home.parse().unwrap());
            headers.insert("host", "localhost:61180".parse().unwrap());
            headers.insert("origin", HERE.parse().unwrap());
            headers
        },
        HOME_CAPSULE_ID,
    )
    .unwrap();
    let token = |step: &str, request: Value| {
        let dir = place.dir.path();
        gateway_home_tab::token_for_step(dir, &context, &opening, step, &request).is_some()
    };
    assert!(
        !token("custody.pool.install", json!({"pool": "a"})),
        "nobody asks now"
    );
    place.tab(&opening, "request", with(step)).await;
    assert!(token("custody.pool.install", json!({"pool": "a"})));
    assert!(!token("custody.pool.install", json!({"pool": "b"})));
    assert!(!token("custody.pool.remove", json!({"pool": "a"})));
}
