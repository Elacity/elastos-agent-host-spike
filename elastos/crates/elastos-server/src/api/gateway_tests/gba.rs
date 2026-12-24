use super::*;

#[cfg(unix)]
#[tokio::test]
async fn gba_viewer_storage_requires_exact_preconditions_and_preserves_the_winner() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    let token = issue_home_launch_token(dir.path(), GBA_EMULATOR_CAPSULE_ID).unwrap();
    let uri = "/api/viewers/gba-emulator/storage/gba-emulator/save/conflict.sav";
    let send = |headers: Vec<(&str, String)>| {
        let mut request = Request::builder()
            .method("PUT")
            .uri(uri)
            .header(HOST, "localhost:61180")
            .header("origin", "null")
            .header("x-elastos-home-token", &token);
        for (key, value) in headers {
            request = request.header(key, value);
        }
        app.clone()
            .oneshot(request.body(Body::from("winner")).unwrap())
    };
    for (headers, expected) in [
        (vec![], StatusCode::PRECONDITION_REQUIRED),
        (vec![("if-match", "*".to_string())], StatusCode::BAD_REQUEST),
        (
            vec![("if-match", "garbage".to_string())],
            StatusCode::BAD_REQUEST,
        ),
        (
            vec![("if-match", format!("W/\"{}\"", "a".repeat(64)))],
            StatusCode::BAD_REQUEST,
        ),
        (
            vec![("if-none-match", "other".to_string())],
            StatusCode::BAD_REQUEST,
        ),
        (
            vec![
                ("if-none-match", "*".to_string()),
                ("if-match", format!("\"{}\"", "a".repeat(64))),
            ],
            StatusCode::BAD_REQUEST,
        ),
        (
            vec![
                ("if-none-match", "*".to_string()),
                ("if-none-match", "*".to_string()),
            ],
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(send(headers).await.unwrap().status(), expected);
    }
    let saved = send(vec![("if-none-match", "*".to_string())])
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    assert!(saved
        .headers()
        .get("access-control-expose-headers")
        .unwrap()
        .to_str()
        .unwrap()
        .split(',')
        .any(|header| header.trim().eq_ignore_ascii_case("etag")));
    let revision = saved
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(
        send(vec![("if-none-match", "*".to_string())])
            .await
            .unwrap()
            .status(),
        StatusCode::PRECONDITION_FAILED
    );
    assert_eq!(
        send(vec![("if-match", format!("\"{}\"", "0".repeat(64)))])
            .await
            .unwrap()
            .status(),
        StatusCode::PRECONDITION_FAILED
    );
    let restored = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restored.headers().get("etag").unwrap(), revision.as_str());
    assert!(restored
        .headers()
        .get("access-control-expose-headers")
        .unwrap()
        .to_str()
        .unwrap()
        .split(',')
        .any(|header| header.trim().eq_ignore_ascii_case("etag")));
    assert_eq!(
        axum::body::to_bytes(restored.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
        b"winner"
    );
    assert_eq!(
        send(vec![("if-match", revision)]).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
}

#[test]
fn gba_nonogram_manifest_parses_through_canonical_capsule_schema() {
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../capsules/gba-nonogram/capsule.json"
    )))
    .expect("gba-nonogram manifest must parse through CapsuleManifest");

    assert_eq!(manifest.name, "gba-nonogram");
    assert_eq!(manifest.role, elastos_common::CapsuleRole::Content);
    assert_eq!(manifest.viewer.as_deref(), Some("gba-emulator"));
    assert_eq!(manifest.icon.as_deref(), Some("icons"));
}

#[cfg(unix)]
#[tokio::test]
async fn home_content_launch_uses_the_bound_gba_viewer_without_compute() {
    let dir = tempfile::tempdir().unwrap();
    let state = library_test_state(dir.path()).await;
    write_test_viewer_capsule(
        dir.path(),
        "gba-substitute",
        GBA_EMULATOR_CAPSULE_ID,
        "substitute.gba",
        "Substitute ROM",
    );
    let app = gateway_router(state);

    let launched = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", granted_home_app_token(dir.path()))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"gba-ucity"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = launched.status();
    let body = axum::body::to_bytes(launched.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let launch: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(launch["route"].as_str().is_some_and(
        |route| route.contains("/apps/gba-emulator/") && route.contains("capsule=gba-ucity")
    ));
    assert!(launch["status"].is_null());

    let route = url::Url::parse("http://localhost")
        .unwrap()
        .join(launch["route"].as_str().unwrap())
        .unwrap();
    assert_eq!(route.host_str(), Some("localhost"));
    let token = url::form_urlencoded::parse(route.fragment().unwrap().as_bytes())
        .find_map(|(key, value)| (key == "home_token").then(|| value.into_owned()))
        .unwrap();
    let content = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/viewers/gba-emulator/content/gba-ucity")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(content.status(), StatusCode::OK);

    let save_uri = "/api/viewers/gba-emulator/storage/gba-ucity/save/rom-id.sav";
    let saved = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(save_uri)
                .header("if-none-match", "*")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::from("uCity save bytes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);

    let restored = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(save_uri)
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restored.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(restored.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"uCity save bytes");

    let viewer_substitution = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/viewers/gba-emulator/storage/gba-emulator/save/rom-id.sav")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(viewer_substitution.status(), StatusCode::UNAUTHORIZED);

    let resource_substitution = app
        .oneshot(
            Request::builder()
                .uri("/api/viewers/gba-emulator/storage/gba-substitute/save/rom-id.sav")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resource_substitution.status(), StatusCode::UNAUTHORIZED);
}

#[cfg(unix)]
#[tokio::test]
async fn home_launches_gba_nonogram_through_the_bound_viewer() {
    let dir = tempfile::tempdir().unwrap();
    let state = library_test_state(dir.path()).await;
    write_test_viewer_capsule(
        dir.path(),
        "gba-nonogram",
        GBA_EMULATOR_CAPSULE_ID,
        "nonogram.gba",
        "Nonogram Advance",
    );
    let app = gateway_router(state);

    let launched = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", granted_home_app_token(dir.path()))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"gba-nonogram"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = launched.status();
    let body = axum::body::to_bytes(launched.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let launch: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(launch["route"].as_str().is_some_and(
        |route| route.contains("/apps/gba-emulator/") && route.contains("capsule=gba-nonogram")
    ));

    let route = url::Url::parse("http://localhost")
        .unwrap()
        .join(launch["route"].as_str().unwrap())
        .unwrap();
    let token = url::form_urlencoded::parse(route.fragment().unwrap().as_bytes())
        .find_map(|(key, value)| (key == "home_token").then(|| value.into_owned()))
        .unwrap();
    let content = app
        .oneshot(
            Request::builder()
                .uri("/api/viewers/gba-emulator/content/gba-nonogram")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(content.status(), StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn old_install_upgrade_encrypts_ucity_save_and_state_before_normal_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let state = library_test_state(dir.path()).await;
    let context = bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap();
    let protection =
        crate::auth::store_test_principal_root_protection(dir.path(), context.principal_id());
    let save_uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/rom-id.sav",
        protection.localhost_root
    );
    let state_uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/states/rom-id.ss1",
        protection.localhost_root
    );
    let save_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &save_uri).unwrap();
    let state_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &state_uri).unwrap();
    std::fs::create_dir_all(save_path.parent().unwrap()).unwrap();
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    std::fs::write(&save_path, b"old-install uCity save").unwrap();
    std::fs::write(&state_path, b"old-install uCity state").unwrap();

    crate::api::auth_gateway::verify_configured_principal_roots_ready(dir.path())
        .expect_err("old install must not be ready while declared objects are plaintext");
    let backup_parent = dir.path().join("backups");
    std::fs::create_dir_all(&backup_parent).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&backup_parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let backup_dir = backup_parent.join("principal-root-upgrade-regression");
    let receipt = crate::api::auth_gateway::migrate_configured_principal_roots_offline(
        dir.path(),
        &backup_dir,
    )
    .unwrap();

    assert_eq!(receipt.status, "migrated");
    assert_eq!(receipt.root_count, 1);
    assert_eq!(receipt.object_count, 2);
    assert_ne!(
        std::fs::read(&save_path).unwrap(),
        b"old-install uCity save"
    );
    assert_ne!(
        std::fs::read(&state_path).unwrap(),
        b"old-install uCity state"
    );
    assert!(backup_dir.join("upgrade-receipt.json").is_file());
    assert!(backup_dir.join("root-000/receipt.json").is_file());
    let encrypted_backups = std::fs::read_dir(backup_dir.join("root-000"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with(".encrypted.backup")
        })
        .collect::<Vec<_>>();
    assert_eq!(encrypted_backups.len(), 2);
    for entry in &encrypted_backups {
        let bytes = std::fs::read(entry.path()).unwrap();
        assert!(!bytes
            .windows(b"old-install uCity".len())
            .any(|window| window == b"old-install uCity"));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["schema"],
            "elastos.principal-root.object/v1"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&backup_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&backup_parent)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(
            std::fs::metadata(backup_dir.join("upgrade-receipt.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    crate::api::auth_gateway::verify_configured_principal_roots_ready(dir.path()).unwrap();

    let app = gateway_router(state);
    let launched = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header(
                    "x-elastos-home-token",
                    issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context)
                        .unwrap(),
                )
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"gba-ucity"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = launched.status();
    let body = axum::body::to_bytes(launched.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let launch: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let route = url::Url::parse("http://localhost")
        .unwrap()
        .join(launch["route"].as_str().unwrap())
        .unwrap();
    let token = url::form_urlencoded::parse(route.fragment().unwrap().as_bytes())
        .find_map(|(key, value)| (key == "home_token").then(|| value.into_owned()))
        .unwrap();

    for (scope, name, before, after) in [
        (
            "save",
            "rom-id.sav",
            b"old-install uCity save".as_slice(),
            b"new-install uCity save".as_slice(),
        ),
        (
            "state",
            "rom-id.ss1",
            b"old-install uCity state".as_slice(),
            b"new-install uCity state".as_slice(),
        ),
    ] {
        let uri = format!("/api/viewers/gba-emulator/storage/gba-ucity/{scope}/{name}");
        let restored = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header(HOST, "localhost:61180")
                    .header("origin", "null")
                    .header("x-elastos-home-token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(restored.status(), StatusCode::OK);
        let revision = restored.headers().get("etag").unwrap().clone();
        let bytes = axum::body::to_bytes(restored.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[..], before);

        let saved = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(&uri)
                    .header("if-match", revision)
                    .header(HOST, "localhost:61180")
                    .header("origin", "null")
                    .header("x-elastos-home-token", &token)
                    .body(Body::from(after.to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::NO_CONTENT);

        let reloaded = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header(HOST, "localhost:61180")
                    .header("origin", "null")
                    .header("x-elastos-home-token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reloaded.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(reloaded.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[..], after);
    }
    // The router journey has passed with changed current content. At the
    // accepted-Home boundary cleanup retains proof and removes rollback payload.
    let binary = dir.path().join("elastos");
    let writer = crate::install_transaction::InstallationGuard::acquire(dir.path()).unwrap();
    assert_eq!(
        crate::api::auth_gateway::finalize_configured_principal_root_migrations_with_writer(
            dir.path(),
            &binary,
            &writer,
        )
        .unwrap(),
        2
    );
    assert!(encrypted_backups.iter().all(|entry| !entry.path().exists()));
    assert!(backup_dir.join("upgrade-receipt.json").is_file());
    assert!(backup_dir.join("root-000/receipt.json").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn selected_gba_content_token_rejects_resource_substitution() {
    let dir = tempfile::tempdir().unwrap();
    let state = library_test_state(dir.path()).await;
    write_test_viewer_capsule(
        dir.path(),
        "gba-substitute",
        GBA_EMULATOR_CAPSULE_ID,
        "substitute.gba",
        "Substitute ROM",
    );
    let app = gateway_router(state);
    let token = issue_home_projection_launch_token_with_context(
        dir.path(),
        "gba-ucity",
        GBA_EMULATOR_CAPSULE_ID,
        &bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap(),
    )
    .unwrap();

    let library = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/viewers/gba-emulator/library")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(library.status(), StatusCode::OK);
    let body = axum::body::to_bytes(library.into_body(), usize::MAX)
        .await
        .unwrap();
    let library: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = library["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["capsule"], "gba-ucity");

    let selected = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/viewers/gba-emulator/content/gba-ucity")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected.status(), StatusCode::OK);

    let substituted = app
        .oneshot(
            Request::builder()
                .uri("/api/viewers/gba-emulator/content/gba-substitute")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(substituted.status(), StatusCode::UNAUTHORIZED);
    let body = axum::body::to_bytes(substituted.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8(body.to_vec())
        .unwrap()
        .contains("projection authority mismatch"));
}

#[cfg(unix)]
#[tokio::test]
async fn gba_viewer_reads_only_compatible_library_objects_as_raw_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    let context = local_home_launch_token_context(dir.path()).unwrap();
    assert!(
        crate::auth::stored_principal_record(dir.path(), context.principal_id())
            .unwrap()
            .is_none()
    );
    let principal_root = crate::auth::principal_localhost_root(context.principal_id());

    for (name, bytes) in [
        ("Library/Test.gba", b"gba bytes".as_slice()),
        ("Library/Test.bin", b"other bytes".as_slice()),
    ] {
        let uri = format!("{principal_root}/{name}");
        let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &uri).unwrap();
        crate::auth::write_principal_root_object(
            dir.path(),
            context.principal_id(),
            &principal_root,
            &uri,
            &path,
            bytes,
        )
        .unwrap();
    }

    let token = issue_home_launch_token(dir.path(), GBA_EMULATOR_CAPSULE_ID).unwrap();
    let gba_uri = url::form_urlencoded::byte_serialize(
        format!("{principal_root}/Library/Test.gba").as_bytes(),
    )
    .collect::<String>();
    let read = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/viewers/gba-emulator/library-object?uri={gba_uri}&raw=true"
                ))
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(read.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"gba bytes");

    let unsupported_uri = url::form_urlencoded::byte_serialize(
        format!("{principal_root}/Library/Test.bin").as_bytes(),
    )
    .collect::<String>();
    let denied = app
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/viewers/gba-emulator/library-object?uri={unsupported_uri}&raw=true"
                ))
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
}

#[cfg(unix)]
#[tokio::test]
async fn gba_viewer_save_storage_is_scoped_to_the_launch_principal() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    let token = issue_home_launch_token(dir.path(), GBA_EMULATOR_CAPSULE_ID).unwrap();
    let save_uri = "/api/viewers/gba-emulator/storage/gba-emulator/save/rom-id.sav";

    let saved = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(save_uri)
                .header("if-none-match", "*")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token.clone())
                .body(Body::from("save bytes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);

    let restored = app
        .oneshot(
            Request::builder()
                .uri(save_uri)
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restored.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(restored.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"save bytes");
}

fn set_test_capsule_storage(data_dir: &std::path::Path, name: &str, storage: &str) {
    let path = data_dir.join("capsules").join(name).join("capsule.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["permissions"]["storage"] = json!([storage]);
    std::fs::write(path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn viewer_storage_cannot_reach_the_agents_area() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    let viewer_token = issue_home_launch_token(dir.path(), GBA_EMULATOR_CAPSULE_ID).unwrap();
    let content_token = issue_home_projection_launch_token_with_context(
        dir.path(),
        "gba-ucity",
        GBA_EMULATOR_CAPSULE_ID,
        &bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap(),
    )
    .unwrap();
    let send = |method: &str, uri: String, token: &str| {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(HOST, "localhost:61180")
            .header("origin", "null")
            .header("x-elastos-home-token", token);
        if method == "PUT" {
            request = request.header("if-none-match", "*");
        }
        app.clone()
            .oneshot(request.body(Body::from("not a journal")).unwrap())
    };
    for (capsule, storage, scope, name) in [
        (
            GBA_EMULATOR_CAPSULE_ID,
            "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/*",
            "save",
            "journal",
        ),
        (
            GBA_EMULATOR_CAPSULE_ID,
            "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/*",
            "save",
            "Journal",
        ),
        (
            GBA_EMULATOR_CAPSULE_ID,
            "localhost://Users/self/.appdata/AGENTS/*",
            "state",
            "journal",
        ),
        (
            GBA_EMULATOR_CAPSULE_ID,
            "localhost://Users/self/.AppData/*",
            "save",
            "Agents",
        ),
        (
            "gba-ucity",
            "localhost://Users/self/.AppData/Agents/agent-host/*",
            "save",
            "journal",
        ),
    ] {
        set_test_capsule_storage(dir.path(), capsule, storage);
        let token = if capsule == GBA_EMULATOR_CAPSULE_ID {
            &viewer_token
        } else {
            &content_token
        };
        let uri = format!("/api/viewers/gba-emulator/storage/{capsule}/{scope}/{name}");
        for method in ["PUT", "GET"] {
            let response = send(method, uri.clone(), token).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{method} {storage} {scope} {name}"
            );
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let text = String::from_utf8_lossy(&body);
            assert!(
                text.contains(".AppData/Agents/"),
                "{method} {storage} {scope} {name}: {text}"
            );
        }
    }
    let users = dir.path().join("Users");
    let agents_files = walkdir_files(&users)
        .into_iter()
        .filter(|path| {
            path.to_string_lossy()
                .to_lowercase()
                .contains("/.appdata/agents")
        })
        .collect::<Vec<_>>();
    assert!(agents_files.is_empty(), "{agents_files:?}");
}

fn walkdir_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        found.push(path.clone());
        if path.is_dir() {
            found.extend(walkdir_files(&path));
        }
    }
    found
}

/// The path resolver trims surrounding whitespace, so a grant for
/// "Agents /*" (space, tab or newline) names the real Agents folder. The
/// viewer checks the string it resolves: nothing there is read or written.
#[cfg(unix)]
#[tokio::test]
async fn viewer_storage_whitespace_root_cannot_reach_the_agents_area() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    let context = bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap();
    let viewer_token = issue_home_launch_token(dir.path(), GBA_EMULATOR_CAPSULE_ID).unwrap();
    let content_token = issue_home_projection_launch_token_with_context(
        dir.path(),
        "gba-ucity",
        GBA_EMULATOR_CAPSULE_ID,
        &context,
    )
    .unwrap();
    let root = crate::auth::principal_localhost_root(context.principal_id());
    let planted = |rest: &str| {
        elastos_common::localhost::rooted_localhost_fs_path(
            dir.path(),
            &format!("{root}/.AppData/Agents/{rest}"),
        )
        .unwrap()
    };
    for rest in ["journal", "states/journal"] {
        std::fs::create_dir_all(planted(rest).parent().unwrap()).unwrap();
        std::fs::write(planted(rest), b"planted").unwrap();
    }
    for space in [" ", "\t", "\n"] {
        let storage = format!("localhost://Users/self/.AppData/Agents{space}/*");
        for capsule in [GBA_EMULATOR_CAPSULE_ID, "gba-ucity"] {
            set_test_capsule_storage(dir.path(), capsule, &storage);
            let token = if capsule == GBA_EMULATOR_CAPSULE_ID {
                &viewer_token
            } else {
                &content_token
            };
            for scope in ["save", "state"] {
                let uri = format!("/api/viewers/gba-emulator/storage/{capsule}/{scope}/journal");
                for method in ["GET", "PUT"] {
                    let mut request = Request::builder()
                        .method(method)
                        .uri(&uri)
                        .header(HOST, "localhost:61180")
                        .header("origin", "null")
                        .header("x-elastos-home-token", token);
                    if method == "PUT" {
                        request = request.header("if-none-match", "*");
                    }
                    let response = app
                        .clone()
                        .oneshot(request.body(Body::from("overwritten")).unwrap())
                        .await
                        .unwrap();
                    let status = response.status();
                    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                        .await
                        .unwrap();
                    assert_eq!(
                        status,
                        StatusCode::FORBIDDEN,
                        "{method} {storage:?} {capsule} {scope}: {}",
                        String::from_utf8_lossy(&body)
                    );
                    assert!(!String::from_utf8_lossy(&body).contains("planted"));
                }
            }
        }
    }
    for rest in ["journal", "states/journal"] {
        assert_eq!(std::fs::read(planted(rest)).unwrap(), b"planted", "{rest}");
    }
    let agents = planted("");
    let mut files = walkdir_files(&agents)
        .into_iter()
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(files, vec![planted("journal"), planted("states/journal")]);
}

#[cfg(unix)]
async fn launch_signed_nonogram(data: &std::path::Path) -> (StatusCode, serde_json::Value, u64) {
    let state = GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
        cache_dir: data.to_owned(),
        data_dir: data.to_owned(),
    };
    let home_token = granted_home_app_token(data);
    let signature_calls = super::super::gateway_home_token::home_launch_signature_calls_for_test;
    let before = signature_calls(data);
    let response = gateway_router(state)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"gba-nonogram"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&body).unwrap(),
        signature_calls(data) - before,
    )
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_requires_the_signed_viewer_to_match_the_content_pin() {
    use crate::bundle_admission::tests::CID_A;
    use crate::setup::release_closure_tests::signed_gba_home;

    let matching = signed_gba_home(Some).await;
    let (status, launch, signed) = launch_signed_nonogram(&matching.data).await;
    assert_eq!(status, StatusCode::OK, "{launch}");
    assert!(launch["route"].as_str().is_some_and(
        |route| route.contains("/apps/gba-emulator/") && route.contains("capsule=gba-nonogram")
    ));
    assert!(signed > 0);

    // Sign the same content with a different valid pin. The viewer stays intact.
    let mismatched = signed_gba_home(|_| Some(CID_A.into())).await;
    let (status, refusal, signed) = launch_signed_nonogram(&mismatched.data).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refusal["code"], "capsule_admission_refused");
    let error = refusal["error"].as_str().unwrap();
    assert!(
        error.contains("bundle_requirement_mismatch")
            && error.contains(CID_A)
            && error.contains("differs from the signed release CID"),
        "{error}"
    );
    assert_eq!(
        signed, 0,
        "Home signed a launch token for a mismatched viewer"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_refuses_a_tampered_gba_emulator_dependency_before_a_token() {
    let home = crate::setup::release_closure_tests::installed_signed_gba_viewer().await;
    std::fs::write(
        home.data.join("capsules/object-provider/payload.bin"),
        b"tampered",
    )
    .unwrap();
    let (status, refusal, signed) = launch_signed_nonogram(&home.data).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refusal["code"], "capsule_admission_refused");
    let error = refusal["error"].as_str().unwrap_or("");
    assert!(
        error.contains("object-provider") && error.contains("installed bytes differ"),
        "{error}"
    );
    assert_eq!(
        signed, 0,
        "package refusal must precede launch token issuance"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn viewer_content_serves_a_signed_rom_and_refuses_tampered_bytes() {
    let home = crate::setup::release_closure_tests::installed_signed_gba_viewer().await;
    let context = bind_device_session_grant(&home.data, &[HOME_CAPSULE_ID]).unwrap();
    let token = issue_home_projection_launch_token_with_context(
        &home.data,
        "gba-nonogram",
        GBA_EMULATOR_CAPSULE_ID,
        &context,
    )
    .unwrap();
    let state = GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
        cache_dir: home.data.clone(),
        data_dir: home.data.clone(),
    };
    let app = gateway_router(state);
    let fetch = |app: axum::Router| {
        let token = token.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .uri("/api/viewers/gba-emulator/content/gba-nonogram")
                    .header(HOST, "localhost:61180")
                    .header("origin", "null")
                    .header("x-elastos-home-token", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
    let clean = fetch(app.clone()).await;
    assert_eq!(clean.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(clean.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
        b"rom".as_slice()
    );
    std::fs::write(
        home.data.join("capsules/gba-nonogram/nonogram.gba"),
        b"tampered",
    )
    .unwrap();
    let tampered = fetch(app).await;
    let status = tampered.status();
    let body = axum::body::to_bytes(tampered.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.is_empty(), "{}", String::from_utf8_lossy(&body));
}

/// A source Home can read the pin. Viewer bytes and viewer storage still
/// require the acquired closure. The same capsule with the pin removed is
/// the control.
#[cfg(unix)]
#[tokio::test]
async fn a_pinned_content_capsule_gets_no_viewer_bytes_or_storage_without_its_closure() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    std::fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
    let viewer = data.join("capsules/gba-emulator");
    std::fs::create_dir_all(viewer.join("browser")).unwrap();
    std::fs::write(viewer.join("browser/index.html"), "viewer").unwrap();
    std::fs::write(
        viewer.join("capsule.json"),
        serde_json::to_vec(&json!({
            "schema": "elastos.capsule/v1",
            "name": "gba-emulator",
            "version": "0.1.0",
            "role": "viewer",
            "type": "wasm",
            "entrypoint": "gba-emulator.wasm"
        }))
        .unwrap(),
    )
    .unwrap();
    let content = data.join("capsules/gba-ucity");
    std::fs::create_dir_all(&content).unwrap();
    std::fs::write(content.join("ucity.gba"), b"rom").unwrap();
    let mut pinned = json!({
        "schema": "elastos.capsule/v1",
        "name": "gba-ucity",
        "version": "0.1.0",
        "role": "content",
        "type": "data",
        "entrypoint": "ucity.gba",
        "viewer": "gba-emulator",
        "permissions": {
            "storage": ["localhost://Users/self/.AppData/LocalHost/GBA/gba-ucity/*"]
        },
        "requires": [{
            "name": "gba-emulator",
            "kind": "capsule",
            "cid": "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"
        }]
    });
    std::fs::write(
        content.join("capsule.json"),
        serde_json::to_vec(&pinned).unwrap(),
    )
    .unwrap();
    std::fs::write(
        data.join("components.json"),
        serde_json::to_vec(&json!({
            "external": {
                "gba-emulator": {
                    "install_path": "capsules/gba-emulator",
                    "platforms": {}
                },
                "gba-ucity": {
                    "install_path": "capsules/gba-ucity",
                    "platforms": {}
                }
            },
            "capsules": {},
            "profiles": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let token = issue_home_launch_token(data, GBA_EMULATOR_CAPSULE_ID).unwrap();
    let state = GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
        cache_dir: data.to_path_buf(),
        data_dir: data.to_path_buf(),
    };
    let app = gateway_router(state);
    let content_request = |token: &str| {
        Request::builder()
            .uri("/api/viewers/gba-emulator/content/gba-ucity")
            .header(HOST, "localhost:61180")
            .header("origin", "null")
            .header("x-elastos-home-token", token)
            .body(Body::empty())
            .unwrap()
    };
    let storage_request = || {
        Request::builder()
            .uri("/api/viewers/gba-emulator/storage/gba-ucity/save/rom.sav")
            .header(HOST, "localhost:61180")
            .header("origin", "null")
            .header("x-elastos-home-token", &token)
    };
    let save_request = || {
        storage_request()
            .method("PUT")
            .header("if-none-match", "*")
            .body(Body::from("save bytes"))
            .unwrap()
    };
    let read_save = || storage_request().body(Body::empty()).unwrap();
    let named = |root: &std::path::Path, name: &str| {
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.file_name().and_then(|part| part.to_str()) == Some(name) {
                    return true;
                }
                if path.is_dir() {
                    stack.push(path);
                }
            }
        }
        false
    };

    let hidden = app.clone().oneshot(content_request(&token)).await.unwrap();
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    let hidden_body = axum::body::to_bytes(hidden.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        hidden_body.is_empty(),
        "{}",
        String::from_utf8_lossy(&hidden_body)
    );
    let refused = app.clone().oneshot(save_request()).await.unwrap();
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    assert!(!named(data, "rom.sav"));

    let requires = pinned.as_object_mut().unwrap().remove("requires").unwrap();
    std::fs::write(
        content.join("capsule.json"),
        serde_json::to_vec(&pinned).unwrap(),
    )
    .unwrap();
    let open = app.clone().oneshot(content_request(&token)).await.unwrap();
    assert_eq!(open.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(open.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
        b"rom"
    );
    let stored = app.clone().oneshot(save_request()).await.unwrap();
    assert_eq!(stored.status(), StatusCode::NO_CONTENT);
    assert!(named(data, "rom.sav"));

    let saved = app.clone().oneshot(read_save()).await.unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(saved.into_body(), 4096).await.unwrap(),
        "save bytes"
    );

    // Keep the save and launch token in place while restoring the pin.
    pinned["requires"] = requires;
    std::fs::write(
        content.join("capsule.json"),
        serde_json::to_vec(&pinned).unwrap(),
    )
    .unwrap();
    let hidden = app.oneshot(read_save()).await.unwrap();
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    assert!(axum::body::to_bytes(hidden.into_body(), 4096)
        .await
        .unwrap()
        .is_empty());
}
