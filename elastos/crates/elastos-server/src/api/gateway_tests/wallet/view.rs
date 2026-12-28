use super::super::*;

const VIEW: &str = "/api/apps/wallet/view";

async fn save(app: &Router, token: &str, change: &str) -> (StatusCode, String) {
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri(VIEW)
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(change.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// What a Wallet that opens now gets.
async fn opened(app: &Router, token: &str) -> serde_json::Value {
    let uri = "/api/apps/wallet/wallet/summary";
    let (status, summary) =
        super::super::home_system::home_test_get_json(app, uri, token, "null").await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    summary["view"].clone()
}

#[tokio::test]
async fn wallet_keeps_what_each_person_chose_and_never_guesses() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let person = |name: &str, credential: &str| {
        passkey_authority_with_name_role_credential(
            dir.path(),
            Some(name),
            crate::auth::RuntimePrincipalRole::Admin,
            credential,
        )
    };
    let (maya, omar) = (person("Maya", "maya-key"), person("Omar", "omar-key"));
    for one in [&maya, &omar] {
        crate::auth::store_test_principal_root_protection(dir.path(), &one.principal_id);
    }
    let token = |capsule: &str, one| {
        projection_launch_token_for_authority_context(dir.path(), capsule, one)
    };
    let (hers, his) = (
        token(WALLET_CAPSULE_ID, &maya),
        token(WALLET_CAPSULE_ID, &omar),
    );
    // Dollars first, for a person who has no other money here.
    let new = json!({"currency": "usd", "hidden": false});
    assert_eq!(opened(&app, &hers).await, new);

    // Each change names one thing, and the other one stays.
    let (status, body) = save(&app, &hers, r#"{"hidden":true}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = save(&app, &hers, r#"{"currency":"ela"}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let chosen = json!({"currency": "ela", "hidden": true});
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), chosen);
    assert_eq!(opened(&app, &hers).await, chosen);
    assert_eq!(opened(&app, &his).await, new, "it is hers alone");

    for wrong in [
        r#"{"currency":"doge"}"#,
        r#"{"hidden":"yes"}"#,
        r#"{"hidden":false,"balance":1}"#,
    ] {
        let (status, body) = save(&app, &hers, wrong).await;
        assert!(status.is_client_error(), "{wrong}: {status} {body}");
    }
    let other_app = token(INBOX_CAPSULE_ID, &maya);
    assert!(!save(&app, &other_app, r#"{"hidden":false}"#)
        .await
        .0
        .is_success());
    assert_eq!(opened(&app, &hers).await, chosen);

    // A file that nobody can read any more is no choice, and no "not hidden".
    let uri = format!(
        "{}/.AppData/ElastOS/Wallet/view.json",
        crate::auth::principal_localhost_root(&maya.principal_id)
    );
    let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
    let mut damaged = std::fs::read(&path).unwrap();
    damaged[9] = 0xff;
    std::fs::write(&path, &damaged).unwrap();
    assert_eq!(opened(&app, &hers).await, Value::Null);
    let (status, body) = save(&app, &hers, r#"{"currency":"usd"}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        opened(&app, &hers).await,
        json!({"currency": "usd", "hidden": true})
    );
    assert_eq!(
        save(&app, &hers, r#"{"hidden":false}"#).await.0,
        StatusCode::OK
    );
    assert_eq!(opened(&app, &hers).await, new);
}
