//! Viewer is opened for one file of the person who opened it, gets that file
//! and nothing else.

use super::*;
use crate::file_viewer::FILE_VIEWER_APP;

const APP_PAGE: &str = include_str!("../../../../../../capsules/file-viewer/browser/index.html");
const MANIFEST: &str = include_str!("../../../../../../capsules/file-viewer/capsule.json");

fn seed_viewer(data_dir: &std::path::Path) {
    activate_test_capsule(data_dir, FILE_VIEWER_APP);
    let folder = data_dir.join("capsules").join(FILE_VIEWER_APP);
    std::fs::create_dir_all(folder.join("browser")).unwrap();
    std::fs::write(folder.join("capsule.json"), MANIFEST).unwrap();
    std::fs::write(folder.join("browser/index.html"), APP_PAGE).unwrap();
}

struct Person {
    context: HomeLaunchTokenContext,
    home_token: String,
    root: String,
}

fn person(data_dir: &std::path::Path) -> Person {
    let context = bind_device_session_grant(data_dir, &[HOME_CAPSULE_ID]).unwrap();
    Person {
        home_token: issue_home_launch_token_with_context(data_dir, HOME_CAPSULE_ID, &context)
            .unwrap(),
        root: crate::auth::principal_localhost_root(context.principal_id()),
        context,
    }
}

impl Person {
    fn keep(&self, data_dir: &std::path::Path, name: &str, bytes: &[u8]) -> String {
        let uri = format!("{}/{name}", self.root);
        let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
        crate::auth::write_principal_root_object(
            data_dir,
            self.context.principal_id(),
            &self.root,
            &uri,
            &path,
            bytes,
        )
        .unwrap();
        uri
    }

    async fn open(&self, app: &Router, query: serde_json::Value) -> (StatusCode, Value) {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/apps/home/launch")
            .header("x-elastos-home-token", &self.home_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"target": FILE_VIEWER_APP, "query": query}).to_string(),
            ))
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    async fn grant(&self, app: &Router, uri: &str) -> String {
        let (status, launched) = self.open(app, json!({ "objectUri": uri })).await;
        assert_eq!(status, StatusCode::OK, "{launched}");
        launched["opening"].as_str().unwrap().to_string()
    }
}

async fn read(app: &Router, method: &str, path: &str, token: &str) -> (StatusCode, Vec<u8>) {
    let request = test_browser_request("localhost:61180", "null")
        .method(method)
        .uri(path)
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let answer = app.clone().oneshot(request).await.unwrap();
    let status = answer.status();
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, body.to_vec())
}

const OPENED: &str = "/api/viewers/file-viewer/opened-file";
const CONTENT: &str = "/api/viewers/file-viewer/opened-file/content";

fn encoded(uri: &str) -> String {
    url::form_urlencoded::byte_serialize(uri.as_bytes()).collect()
}

#[cfg(unix)]
#[tokio::test]
async fn viewer_gets_the_one_file_it_was_opened_for() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    seed_viewer(dir.path());
    let owner = person(dir.path());
    let rent = owner.keep(dir.path(), "Documents/Rent 2027.pdf", b"%PDF-1.7 rent");
    let bank = owner.keep(dir.path(), "Documents/Bank.pdf", b"%PDF-1.7 bank");

    // Whatever else the asking app tells, the tab has the file's own name and
    // its address has none of it.
    let (status, launched) = owner
        .open(
            &app,
            json!({"objectUri": rent, "uri": rent, "name": "Something else.pdf", "mime": "text/html", "token": "x"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    assert_eq!(launched["title"], "Rent 2027.pdf");
    assert_eq!(launched["attach_kind"], "tab");
    assert_eq!(launched["route"], "");
    let token = launched["opening"].as_str().unwrap().to_string();
    for told in ["Rent", "Something", "Documents", "mime"] {
        assert!(!token.contains(told), "{told} is in {token}");
    }

    let (status, about) = read(&app, "GET", OPENED, &token).await;
    let about: Value = serde_json::from_slice(&about).unwrap();
    assert_eq!(status, StatusCode::OK, "{about}");
    assert_eq!(
        (&about["name"], &about["size"], &about["media_type"]),
        (
            &json!("Rent 2027.pdf"),
            &json!(13),
            &json!("application/pdf")
        )
    );
    assert_eq!(
        about.as_object().unwrap().len(),
        4,
        "no address, no person and no revision: {about}"
    );
    assert_eq!(
        read(&app, "GET", CONTENT, &token).await,
        (StatusCode::OK, b"%PDF-1.7 rent".to_vec())
    );

    // The same grant opens nothing else, by whichever way it is asked.
    for (method, path) in [
        ("GET", format!("{OPENED}?uri={}", encoded(&bank))),
        ("GET", format!("{CONTENT}?uri={}", encoded(&bank))),
    ] {
        let (_, body) = read(&app, method, &path, &token).await;
        assert!(
            !String::from_utf8_lossy(&body).contains("ank"),
            "{path} answered with another file"
        );
    }
    for (method, path) in [
        ("GET", "/api/viewers/file-viewer/library".to_string()),
        (
            "GET",
            format!(
                "/api/viewers/file-viewer/library-object?raw=true&uri={}",
                encoded(&bank)
            ),
        ),
        (
            "GET",
            format!(
                "/api/viewers/file-viewer/library-object?raw=true&uri={}",
                encoded(&rent)
            ),
        ),
        (
            "GET",
            format!(
                "/api/viewers/file-viewer/library-object?stat_only=true&uri={}",
                encoded(&bank)
            ),
        ),
        (
            "GET",
            "/api/viewers/file-viewer/content/gba-ucity".to_string(),
        ),
        (
            "GET",
            "/api/viewers/file-viewer/storage/file-viewer/save/a.txt".to_string(),
        ),
        (
            "PUT",
            "/api/viewers/file-viewer/storage/file-viewer/save/a.txt".to_string(),
        ),
        (
            "GET",
            format!("/api/provider/object/download/raw?uri={}", encoded(&bank)),
        ),
        ("POST", "/api/provider/object/list".to_string()),
        ("POST", "/api/provider/object/read".to_string()),
        ("POST", "/api/provider/object/open_viewer".to_string()),
        ("GET", "/api/apps/home/summary".to_string()),
        ("POST", "/api/apps/home/launch".to_string()),
        ("PUT", OPENED.to_string()),
        ("DELETE", CONTENT.to_string()),
        ("GET", "/api/viewers/gba-emulator/opened-file".to_string()),
    ] {
        let (status, body) = read(&app, method, &path, &token).await;
        assert!(
            status.is_client_error(),
            "{method} {path}: {status} {}",
            String::from_utf8_lossy(&body)
        );
    }

    // Another opening has another file, and the first keeps its own.
    let second = owner.grant(&app, &bank).await;
    assert_eq!(
        read(&app, "GET", CONTENT, &second).await.1,
        b"%PDF-1.7 bank".to_vec()
    );
    assert_eq!(
        read(&app, "GET", CONTENT, &token).await.1,
        b"%PDF-1.7 rent".to_vec()
    );

    // A file that is gone is gone for the open window too.
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &rent).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        read(&app, "GET", OPENED, &token).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(&app, "GET", CONTENT, &token).await.0,
        StatusCode::NOT_FOUND
    );
}

#[cfg(unix)]
#[tokio::test]
async fn viewer_opens_only_a_file_of_this_person_that_it_can_show() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    seed_viewer(dir.path());
    let owner = person(dir.path());
    let own = owner.keep(dir.path(), "Documents/Own.pdf", b"own");
    let archive = owner.keep(dir.path(), "Documents/Trip.zip", b"PK");
    let folder = format!("{}/Documents", owner.root);

    let other_root = owner.root.replace("person:", "person:other-");
    let other_root = if other_root == owner.root {
        format!("{}-other", owner.root)
    } else {
        other_root
    };
    let foreign = format!("{other_root}/Documents/Theirs.pdf");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &foreign).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"theirs").unwrap();

    // A name in the person's own folder that leads out of it.
    let link = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!("{folder}/Linked.pdf"),
    )
    .unwrap();
    std::os::unix::fs::symlink(&path, link).unwrap();

    for (case, query) in [
        ("no file", json!({})),
        ("an empty name", json!({"objectUri": "", "uri": ""})),
        (
            "a file that is not there",
            json!({"uri": format!("{folder}/Gone.pdf")}),
        ),
        ("another app's kind", json!({ "uri": archive })),
        ("a folder", json!({ "uri": folder })),
        ("another person's file", json!({ "uri": foreign })),
        ("a link", json!({"uri": format!("{folder}/Linked.pdf")})),
        (
            "a way around",
            json!({"uri": format!("{folder}/../Documents/Own.pdf")}),
        ),
        ("a web address", json!({"uri": "https://example.org/a.pdf"})),
        ("a path", json!({"uri": "/etc/hosts.pdf"})),
    ] {
        let (status, refused) = owner.open(&app, query).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}: {refused}");
        assert!(refused.get("route").is_none(), "{case}");
        let words = refused["error"].as_str().unwrap();
        assert!(!words.contains("localhost://"), "{case}: {words}");
    }

    // A grant for the app that names no file has none.
    let bare = issue_home_projection_launch_token_with_context(
        dir.path(),
        FILE_VIEWER_APP,
        FILE_VIEWER_APP,
        &owner.context,
    )
    .unwrap();
    assert_eq!(
        read(&app, "GET", OPENED, &bare).await.0,
        StatusCode::NOT_FOUND
    );
    // A grant that names a file which Viewer does not show gives no byte of it.
    for uri in [&archive, &foreign, &folder] {
        let other = issue_home_projection_launch_token_with_context(
            dir.path(),
            uri,
            FILE_VIEWER_APP,
            &owner.context,
        )
        .unwrap();
        for path in [OPENED, CONTENT] {
            let (status, body) = read(&app, "GET", path, &other).await;
            let told = String::from_utf8_lossy(&body).to_string();
            assert!(status.is_client_error(), "{path} {uri}: {status} {told}");
            assert!(!told.contains("PK") && !told.contains("theirs"), "{told}");
        }
    }
    // Another viewer has no such address, also with a grant of its own.
    write_test_browser_capsule(dir.path(), "gba-emulator", "viewer", "Games", None);
    let games = issue_home_projection_launch_token_with_context(
        dir.path(),
        &own,
        "gba-emulator",
        &owner.context,
    )
    .unwrap();
    for path in ["opened-file", "opened-file/content"] {
        let path = format!("/api/viewers/gba-emulator/{path}");
        assert_eq!(
            read(&app, "GET", &path, &games).await.0,
            StatusCode::NOT_FOUND
        );
    }
    // A grant of another app for the same file is no grant of Viewer.
    let library = issue_home_projection_launch_token_with_context(
        dir.path(),
        &own,
        LIBRARY_CAPSULE_ID,
        &owner.context,
    )
    .unwrap();
    assert!(read(&app, "GET", CONTENT, &library)
        .await
        .0
        .is_client_error());
    assert!(read(&app, "GET", CONTENT, "").await.0.is_client_error());
}

#[test]
fn search_names_installed_viewers_for_files_only() {
    let dir = tempfile::tempdir().unwrap();
    let hit = |kind: &str, name: &str| {
        json!({
            "schema": crate::library::search::FOUND_SCHEMA,
            "kind": kind, "name": name, "opens_in": null,
        })
    };
    let mut answer = json!({"hits": [
        hit("file", "one.pdf"), hit("file", "two.mp4"), hit("file", "three.mp3"),
        hit("directory", "folder.pdf"), hit("file", "four.bin"),
    ]});
    crate::library::fill_fenced_library_fields(dir.path(), &mut answer);
    assert!(answer["hits"][0].get("viewer").is_none());
    assert!(answer["hits"][0].get("viewers").is_none());
    seed_viewer(dir.path());
    crate::library::fill_fenced_library_fields(dir.path(), &mut answer);
    for index in 0..3 {
        assert_eq!(answer["hits"][index]["viewer"], FILE_VIEWER_APP);
        assert_eq!(answer["hits"][index]["viewers"][0]["id"], FILE_VIEWER_APP);
    }
    assert!(answer["hits"][3].get("viewers").is_none());
    assert!(answer["hits"][4].get("viewers").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn library_names_viewer_for_the_files_that_no_other_app_has() {
    let dir = tempfile::tempdir().unwrap();
    let state = library_test_state(dir.path()).await;
    let owner = person(dir.path());
    let names = |state: &GatewayState, uri: String| {
        let state = state.clone();
        let context = owner.context.clone();
        async move {
            let stat = crate::api::viewer_gateway::viewer_object_request(
                &state.data_dir,
                state.provider_registry.as_ref().unwrap(),
                &context,
                "library",
                "stat",
                json!({ "uri": uri }),
            )
            .await
            .unwrap();
            stat["data"]["object"]["viewers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|viewer| format!("{}:{}", viewer["id"], viewer["label"]).replace('"', ""))
                .collect::<Vec<_>>()
        }
    };
    let pdf = owner.keep(dir.path(), "Documents/a.pdf", b"a");
    // Without the app there is nothing to open it with, and Library offers a copy.
    assert!(names(&state, pdf.clone()).await.is_empty());
    seed_viewer(dir.path());
    assert_eq!(names(&state, pdf).await, ["file-viewer:Viewer"]);
    let film = owner.keep(dir.path(), "Videos/a.mp4", b"a");
    assert_eq!(names(&state, film).await, ["file-viewer:Viewer"]);
    let old = owner.keep(dir.path(), "Documents/a.doc", b"a");
    assert!(names(&state, old).await.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_in_a_file_is_asked_about_in_the_name_of_viewer() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    seed_viewer(dir.path());
    let owner = person(dir.path());
    let uri = owner.keep(dir.path(), "Documents/a.pdf", b"a");
    let token = owner.grant(&app, &uri).await;
    let ask = |app_token: String| {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/apps/home/external-link")
            .header("x-elastos-home-token", &owner.home_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "schema": "elastos.home.external-link.request/v1",
                    "app_token": app_token,
                    "url": "https://example.org/house",
                })
                .to_string(),
            ))
            .unwrap();
        let app = app.clone();
        async move {
            let answer = app.oneshot(request).await.unwrap();
            let status = answer.status();
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice::<Value>(&body).unwrap_or_default(),
            )
        }
    };
    // Home asks about a link only while the tab waits for exactly that one.
    let (status, _) = ask(token.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let tab = |more: Value| {
        let mut body = json!({ "opening": token });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/apps/home/tab")
            .header("x-elastos-home-token", &token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let answer = app.oneshot(request).await.unwrap();
            assert_eq!(answer.status(), StatusCode::OK);
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX);
            serde_json::from_slice::<Value>(&body.await.unwrap()).unwrap()
        }
    };
    let visit = tab(json!({"action": "start"})).await["visit"].clone();
    tab(json!({"action": "ready", "visit": visit})).await;
    let link = |url: &str| json!({"action": "request", "visit": visit, "operation": "home:open-external", "url": url});
    let first = tab(link("https://example.org/another")).await["ask"].clone();
    assert_eq!(ask(token.clone()).await.0, StatusCode::FORBIDDEN);
    tab(json!({"action": "take_back", "visit": visit, "ask": first})).await;
    tab(link("https://example.org/house")).await;
    let (status, told) = ask(token.clone()).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(
        (&told["app_id"], &told["app_title"], &told["url"]),
        (
            &json!(FILE_VIEWER_APP),
            &json!("Viewer"),
            &json!("https://example.org/house")
        )
    );
    // Only Viewer's grants name a file; for any other app that is no launch.
    let other = issue_home_projection_launch_token_with_context(
        dir.path(),
        &uri,
        LIBRARY_CAPSULE_ID,
        &owner.context,
    )
    .unwrap();
    assert!(ask(other).await.0.is_client_error());
}

#[cfg(unix)]
#[tokio::test]
async fn each_document_of_viewer_has_its_own_page_rules() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    seed_viewer(dir.path());
    let reading = dir.path().join("capsules/file-viewer/browser/reading");
    std::fs::create_dir_all(&reading).unwrap();
    std::fs::write(reading.join("index.html"), "<p>read</p>").unwrap();
    std::fs::write(reading.join("drawing.svg"), "<svg/>").unwrap();
    for (path, entrypoint) in [
        ("/apps/file-viewer/", true),
        ("/apps/file-viewer/index.html", true),
        ("/apps/file-viewer/reading/index.html", false),
        ("/apps/file-viewer/reading/drawing.svg", false),
    ] {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK, "{path}");
        assert_eq!(
            answer.headers()["content-security-policy"],
            crate::file_viewer::page_rules("http://localhost:61180", entrypoint),
            "{path}"
        );
    }
    assert!(
        !super::super::gateway_home_runtime::is_home_visible_target(FILE_VIEWER_APP),
        "without a file it has nothing to show, so no list has it"
    );
}
