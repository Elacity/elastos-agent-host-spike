//! What the installed release leaves out stands nowhere in Home. The official release names nothing, and there
//! every app and every section is as before.

use super::*;

/// The list of parts of this Home's release: every app that lies there, and the line of a test release when given.
pub(super) fn install_release_list(data_dir: &std::path::Path, left_out: Option<Value>) {
    let apps = std::fs::read_dir(data_dir.join("capsules")).unwrap();
    let external: serde_json::Map<String, Value> = (apps.map(|app| app.unwrap()))
        .filter_map(|app| app.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .map(|name| {
            let place = format!("capsules/{name}");
            (name, json!({"install_path": place, "platforms": {}}))
        })
        .collect();
    let mut listed = json!({"external": external, "capsules": {}, "profiles": {}});
    if let Some(parts) = left_out {
        listed["left_out"] = parts;
    }
    std::fs::write(
        data_dir.join("components.json"),
        serde_json::to_vec(&listed).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn a_part_that_the_release_leaves_out_stands_nowhere_in_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let app = gateway_router(library_test_state(home).await);
    let owner = passkey_authority_with_name(home, Some("owner"));
    let summary = async || {
        let path = "/api/apps/home/summary";
        let (status, summary) = home_system::home_test_get_json(
            &app,
            path,
            &owner.home_token,
            "http://localhost:61180",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        summary
    };
    let named = |rows: &Value, key: &str| -> std::collections::BTreeSet<String> {
        (rows.as_array().unwrap().iter())
            .map(|row| row[key].as_str().unwrap().to_string())
            .collect()
    };
    let page = async |name: &str| {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .uri(format!("/apps/{name}/"))
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap().status()
    };
    let system = async |path: &'static str| {
        home_system::home_test_get_json(&app, path, &owner.system_token, "null").await
    };
    install_release_list(home, None);
    const SYSTEM: &str = "/api/apps/system/summary";
    const CONNECTION: &str = "/api/apps/system/connection";

    let official = summary().await;
    let targets = named(&official["targets"], "target");
    let shown = named(&official["capsule_catalog"]["capsules"], "name");
    for app in ["chat-room", "people"] {
        assert!(targets.contains(app) && shown.contains(app), "{app}");
    }
    assert_eq!(page("chat-room").await, StatusCode::OK);
    let policy = &official["capsule_catalog"]["policy"];
    assert!(policy.get("left_out").is_none(), "{policy}");
    let (_, about) = system(SYSTEM).await;
    assert!(about["source"].is_object() && about.get("left_out").is_none());
    assert_eq!(system(CONNECTION).await.0, StatusCode::OK);

    let parts = json!(["people", "models"]);
    install_release_list(home, Some(parts.clone()));
    let left = summary().await;
    let gone = |all: &std::collections::BTreeSet<String>, rows: &Value, key: &str| {
        all.difference(&named(rows, key))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        gone(&targets, &left["targets"], "target"),
        ["chat-room", "people"]
    );
    assert_eq!(
        gone(&shown, &left["capsule_catalog"]["capsules"], "name"),
        ["chat-room", "people"]
    );
    assert_eq!(page("chat-room").await, StatusCode::NOT_FOUND);
    assert_eq!(page("library").await, StatusCode::OK);
    assert_eq!(left["capsule_catalog"]["policy"]["left_out"], parts);
    assert_eq!(system(SYSTEM).await.1["left_out"], parts);
    assert_eq!(system(CONNECTION).await.0, StatusCode::NOT_FOUND);

    // The next release brings them back.
    install_release_list(home, None);
    assert_eq!(named(&summary().await["targets"], "target"), targets);
    assert_eq!(system(CONNECTION).await.0, StatusCode::OK);
}
