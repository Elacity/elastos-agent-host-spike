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
async fn home_hides_people_and_local_models_and_keeps_the_services_component() {
    use crate::api::capsule_inventory::tests::{model_catalog_fixture, sign_model_catalog};

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let app = gateway_router(library_test_state(home).await);
    let (catalog, bytes) = sign_model_catalog(&model_catalog_fixture());
    std::fs::write(home.join("model-catalog.json"), bytes).unwrap();
    // Keep the same catalog in place so only the release's choice changes.
    let install = |parts| {
        install_release_list(home, parts);
        let path = home.join("components.json");
        let mut list: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        list["model_catalog"] = json!(catalog);
        std::fs::write(path, serde_json::to_vec(&list).unwrap()).unwrap();
    };
    let services = home.join("capsules/services");
    std::fs::create_dir_all(services.join("icons")).unwrap();
    std::fs::write(services.join("icons/icon-32.png"), b"icon").unwrap();
    std::fs::create_dir_all(services.join("browser")).unwrap();
    std::fs::write(services.join("browser/index.html"), "old page").unwrap();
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
    let get = async |path: &str| {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .uri(format!("/apps/{path}"))
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap().status()
    };
    let system = async |path: &'static str| {
        home_system::home_test_get_json(&app, path, &owner.system_token, "null").await
    };
    for app in ["chat-room", "inbox"] {
        let icons = home.join("capsules").join(app).join("icons");
        std::fs::create_dir_all(&icons).unwrap();
        std::fs::write(icons.join("icon-32.png"), b"icon").unwrap();
    }
    install(None);
    const SYSTEM: &str = "/api/apps/system/summary";
    const CONNECTION: &str = "/api/apps/system/connection";

    let official = summary().await;
    let targets = named(&official["targets"], "target");
    let shown = named(&official["capsule_catalog"]["capsules"], "name");
    for app in ["chat-room", "people"] {
        assert!(targets.contains(app) && shown.contains(app), "{app}");
    }
    assert_eq!(get("chat-room/icons/icon-32.png").await, StatusCode::OK);
    assert_eq!(
        official["capsule_catalog"]["model_catalog_state"],
        "verified"
    );
    assert!(shown.contains("model-fixture"));
    assert!(!targets.contains("services") && !shown.contains("services"));
    let policy = &official["capsule_catalog"]["policy"];
    assert!(policy.get("left_out").is_none(), "{policy}");
    let (_, about) = system(SYSTEM).await;
    assert!(about["source"].is_object() && about.get("left_out").is_none());
    assert_eq!(system(CONNECTION).await.0, StatusCode::OK);

    let parts = json!(["people", "models"]);
    install(Some(parts.clone()));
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
        ["chat-room", "model-fixture", "people"]
    );
    assert_eq!(
        left["capsule_catalog"]["model_catalog_state"],
        "unconfigured"
    );
    assert_eq!(
        get("chat-room/icons/icon-32.png").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get("inbox/icons/icon-32.png").await, StatusCode::OK);
    assert!(capsule_is_offered(home, "services"));
    assert!(!named(&left["targets"], "target").contains("services"));
    assert!(!named(&left["capsule_catalog"]["capsules"], "name").contains("services"));
    assert_eq!(get("services").await, StatusCode::NOT_FOUND);
    assert_eq!(get("services/").await, StatusCode::NOT_FOUND);
    assert_eq!(
        get("services/browser/index.html").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get("services/icons/icon-32.png").await, StatusCode::OK);
    assert_eq!(left["capsule_catalog"]["policy"]["left_out"], parts);
    assert_eq!(system(SYSTEM).await.1["left_out"], parts);
    assert_eq!(system(CONNECTION).await.0, StatusCode::NOT_FOUND);

    install(Some(json!(["models"])));
    let models_only = summary().await;
    assert_eq!(named(&models_only["targets"], "target"), targets);
    assert_eq!(
        gone(&shown, &models_only["capsule_catalog"]["capsules"], "name"),
        ["model-fixture"]
    );

    // The next release brings them back.
    install(None);
    let restored = summary().await;
    assert_eq!(named(&restored["targets"], "target"), targets);
    assert_eq!(
        named(&restored["capsule_catalog"]["capsules"], "name"),
        shown
    );
    assert_eq!(system(CONNECTION).await.0, StatusCode::OK);
}
