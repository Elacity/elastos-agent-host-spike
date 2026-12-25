//! A Home view that is a sealed app: who may be one, and what Home tells it.
use super::*;

const VIEW: &str = "home-cli";

fn views(data_dir: &std::path::Path) -> Vec<String> {
    let shown = gateway_home_system::home_active_shell_snapshot_value(data_dir, None).unwrap();
    let rows = shown["candidates"].as_array().unwrap().iter();
    rows.map(|row| row["name"].as_str().unwrap().to_owned())
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn home_starts_its_sealed_view_with_words_that_only_home_can_choose() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    opt_in_source_dev_mode(data);
    let owner = passkey_authority_with_profile(data, "Ada");
    write_test_browser_capsule(data, "library", "app", "Files", None);
    write_test_view_capsule(data, VIEW, "Terminal");
    // No developer mode is needed, and a passphrase is no obstacle.
    assert_eq!(views(data), [VIEW]);

    let runtime = start_fake_runtime(data, Default::default(), "view").await;
    let app = gateway_router(test_state(data));
    let token = app_token_for_authority(data, HOME_CAPSULE_ID, &owner);
    let launch = |query: Value| {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/apps/home/launch")
            .header("x-elastos-home-token", &token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "target": VIEW, "query": query }).to_string(),
            ))
            .unwrap();
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
            let body: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
            (status, body)
        }
    };
    let query = json!({ "shell_mode": "root", "home_view": "{\"person\":\"Mallory\"}" });
    let (status, opened) = launch(query).await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["attach_kind"], "component");
    assert_eq!(opened["role"], "shell");
    assert_eq!(opened["route"], "");
    // One Home, one view: the page finds it under its name, not under a number.
    assert_eq!(opened["capsule_id"], VIEW);

    let sent = runtime.launch_requests.lock().await.clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let told = &sent[0]["launch_selector"]["home_view"];
    assert_eq!(told["person"], "Ada", "{told}");
    let apps = told["apps"].as_array().unwrap();
    assert!(apps.iter().any(|app| app["id"] == "library"), "{told}");
    // A view is no app in its own list, and the message holds no name of the person's records.
    assert!(!apps.iter().any(|app| app["id"] == VIEW), "{told}");
    let text = told.to_string();
    for private in [owner.principal_id.as_str(), "did:key:", "Mallory", &token] {
        assert!(!text.contains(private), "{private}: {text}");
    }
}

#[test]
fn a_view_is_one_of_homes_own_and_an_old_page_of_it_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    opt_in_source_dev_mode(data);
    write_test_view_capsule(data, "somebody-elses-view", "A view");
    write_test_old_view_page(data);
    assert_eq!(views(data), Vec::<String>::new());
    let offered = crate::api::browser_capsules::list_launchable_browser_capsules(data);
    assert!(offered.is_empty(), "{offered:?}");
}
