//! The desktop as a sealed view: who may read its scene and tell it a turn.
use super::home_system::{
    register_documents_resident, spawn_frame_runtime, started_v2_resident, write_frame_coords,
    FRAME_SHELL_TEST_LOCK,
};
use super::*;
use elastos_home_desk::{Did, Message, Scene, Told, Turn};

const HERE: &str = "http://localhost:61180";

fn scene(page: &str, turn: u64) -> Vec<u8> {
    let scene = Scene {
        page: page.into(),
        turn,
        ..Scene::default()
    };
    scene.encode().unwrap()
}

fn turn(page: &str) -> Vec<u8> {
    let home_desk = Turn {
        page: page.into(),
        turn: 1,
        told: vec![Told::Did(Did::Away)],
    };
    serde_json::to_vec(&Message { home_desk }).unwrap()
}

async fn ask(
    app: &axum::Router,
    token: Option<&str>,
    origin: &'static str,
    query: &str,
    turn: Option<Vec<u8>>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = test_browser_request("localhost:61180", origin)
        .method(if turn.is_some() { "POST" } else { "GET" })
        .uri(format!("/api/apps/home/desk?{query}"))
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    let body = turn.map_or_else(Body::empty, Body::from);
    let response = app.clone().oneshot(request.body(body).unwrap()).await;
    let (head, body) = response.unwrap().into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    (head.status, head.headers, body.to_vec())
}

/// Everything that is not this person's own Home page is refused before the
/// Runtime hears of it, and so is a turn that nobody can read.
#[tokio::test]
async fn only_homes_own_page_talks_to_the_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let app = gateway_router(test_state(data));
    let surface = app_token_for_authority(data, HOME_GUI_SHELL_ID, &owner);
    let library = app_token_for_authority(data, "library", &owner);
    for (token, origin) in [
        (None, HERE),
        (Some("invalid"), HERE),
        // The page that draws has a token of its own. It asks Home's page.
        (Some(surface.as_str()), "null"),
        (Some(library.as_str()), "null"),
        (Some(owner.home_token.as_str()), "http://elsewhere.invalid"),
    ] {
        for told in [None, Some(turn("tab-1"))] {
            let (status, _, body) =
                ask(&app, token, origin, "app=home-desk&page=tab-1", told).await;
            let body = String::from_utf8_lossy(&body);
            assert_eq!(status, StatusCode::FORBIDDEN, "{token:?} {origin}: {body}");
        }
    }
    let mine = Some(owner.home_token.as_str());
    for bytes in [b"{".to_vec(), b"{\"home_desk\":{}}".to_vec(), Vec::new()] {
        let (status, ..) = ask(&app, mine, HERE, "app=home-desk", Some(bytes)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let large = vec![b' '; elastos_home_desk::MAX_TURN + 1];
    let (status, ..) = ask(&app, mine, HERE, "app=home-desk", Some(large)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // No Runtime runs. A turn that can be read gets as far as that.
    let (status, ..) = ask(&app, mine, HERE, "app=home-desk", Some(turn("tab-1"))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[cfg(unix)]
#[tokio::test]
async fn a_scene_comes_from_the_managed_runtime_and_only_to_its_person() {
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let guest = passkey_authority_with_name_role(
        data,
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let handle = started_v2_resident(&provider).await;
    let id = handle.id.0.clone();
    provider.testing_show_scene(&id, &owner.principal_id, scene("tab-1", 4));
    let storage = elastos_storage::providers::LocalFSProvider::new(data.join("storage")).await;
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    register_documents_resident(&runtime, &id, &owner.principal_id).await;
    let (url, task, ..) = spawn_frame_runtime(data, runtime, "desk-secret").await;
    write_frame_coords(data, &url, "desk-secret");
    let app = gateway_router(test_state(data));
    let read = |token: &str, page: &str, after: u64| {
        let (app, token) = (app.clone(), token.to_string());
        let query = format!("app={id}&page={page}&after={after}");
        async move { ask(&app, Some(&token), HERE, &query, None).await }
    };

    let (status, headers, body) = read(&owner.home_token, "tab-1", 0).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[CONTENT_TYPE], "application/json");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(Scene::decode(&body).unwrap().turn, 4);
    let revision = headers[crate::api::routes::DESK_REVISION_HEADER].to_str();
    let revision: u64 = revision.unwrap().parse().unwrap();

    // The next scene comes to the read that waits for it.
    let waiting = tokio::spawn(read(&owner.home_token, "tab-1", revision));
    tokio::task::yield_now().await;
    provider.testing_show_scene(&id, &owner.principal_id, scene("tab-1", 5));
    let (status, _, body) = waiting.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(Scene::decode(&body).unwrap().turn, 5);

    // A tab that has said nothing yet waits, and hears nothing of the other.
    let (status, _, body) = read(&owner.home_token, "tab-2", 0).await;
    assert_eq!((status, body.len()), (StatusCode::NO_CONTENT, 0));
    let (status, _, body) = read(&guest.home_token, "tab-1", 0).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!String::from_utf8_lossy(&body).contains("tab-1"));

    // An app is no view, whoever asks: it never gets a turn.
    let query = format!("app={id}");
    for (token, why) in [
        (&owner.home_token, "no view of Home"),
        (&guest.home_token, ""),
    ] {
        let told = Some(turn("tab-1"));
        let (status, _, body) = ask(&app, Some(token), HERE, &query, told).await;
        let body = String::from_utf8_lossy(&body);
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains(why), "{body}");
    }
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
    task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn speed_waits_for_the_first_app_after_new_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let state = test_state(data);
    write_test_view_capsule(data, HOME_DESK_SHELL_ID, "New Desktop");
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(data, bus, "speed").await;
    let app = gateway_router(state);
    let token = granted_home_app_token(data);
    for target in [HOME_DESK_SHELL_ID, DOCUMENTS_CAPSULE_ID] {
        let (status, reply) = launch_from_home(&app, &token, target).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["launch_status"], "launched", "{reply}");
        assert_eq!(
            crate::speed::tests::had_an_app(data),
            target == DOCUMENTS_CAPSULE_ID
        );
    }
}

#[test]
fn terminal_is_the_only_choice_without_the_desktops_view() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    opt_in_source_dev_mode(data);
    write_test_view_capsule(data, HOME_CLI_SHELL_ID, "Terminal");
    let shown = gateway_home_system::home_active_shell_snapshot_value(data, None).unwrap();
    // Home's page says that the Desktop is not there. It does not take somebody
    // to a view that they did not choose.
    assert_eq!(shown["active"], HOME_DESK_SHELL_ID);
    let choices = shown["candidates"].as_array().unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0]["name"], HOME_CLI_SHELL_ID);
}

/// Home has one Desktop, also where an earlier version left the pages of its own
/// one. It keeps its name.
#[test]
fn one_desktop_can_be_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    seed_source_browser_capsules(data);
    write_test_view_capsule(data, HOME_DESK_SHELL_ID, "New Desktop");
    let shown = gateway_home_system::home_active_shell_snapshot_value(data, None).unwrap();
    assert_eq!(shown["active"], HOME_DESK_SHELL_ID);
    let rows = shown["candidates"].as_array().unwrap();
    let desktops: Vec<_> = rows
        .iter()
        .filter(|row| row["name"] != HOME_CLI_SHELL_ID)
        .map(|row| (&row["name"], &row["title"], &row["launchable"]))
        .collect();
    assert_eq!(
        desktops,
        [(&json!(HOME_DESK_SHELL_ID), &json!("Desktop"), &json!(true))]
    );
}
