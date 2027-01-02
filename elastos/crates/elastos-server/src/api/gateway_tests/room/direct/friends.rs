//! Photos, answers, deleting, search and quiet hours of a chat, over HTTP.

use super::*;

const BASE: &str = "/api/apps/chat-room/direct";

async fn ask(
    fixture: &DirectApiRouteFixture,
    method: &str,
    path: &str,
    body: Body,
) -> (StatusCode, serde_json::Value) {
    let uri = format!("{BASE}{path}");
    let request = direct_api_request(Some(&fixture.chat_token), method, &uri, body);
    let response = fixture.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    (status, json_response(response).await)
}

fn chat(fixture: &DirectApiRouteFixture, rest: &str) -> String {
    let id = fixture.peer.conversation_id.replace(':', "%3A");
    format!("/conversations/{id}/{rest}")
}

fn jpeg(length: usize) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
    bytes.resize(length, 7);
    bytes
}

#[tokio::test]
async fn a_photo_is_kept_sent_shown_and_deleted_over_http() {
    let fixture = direct_api_route_fixture().await;
    let photo = jpeg(600_000);
    let (status, kept) = ask(
        &fixture,
        "POST",
        &chat(&fixture, "files?name=beach%20day.jpg"),
        Body::from(photo.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["name"], "beach day.jpg");
    assert_eq!(
        (&kept["photo"], &kept["size"]),
        (&json!(true), &json!(600_000))
    );
    let file = kept["id"].as_str().unwrap();
    // A page is no photo, whatever it is called.
    let (_, page) = ask(
        &fixture,
        "POST",
        &chat(&fixture, "files?name=cat.jpg"),
        Body::from("<script>alert(1)</script>"),
    )
    .await;
    assert_eq!(page["photo"], false);

    let body = json!({"request_id": "photo-1", "text": "", "files": [file, page["id"]]});
    let (status, sent) = ask(
        &fixture,
        "POST",
        &chat(&fixture, "send"),
        Body::from(body.to_string()),
    )
    .await;
    assert_eq!(
        (status, sent),
        (StatusCode::ACCEPTED, json!({"status": "waiting"}))
    );
    let (status, details) = ask(&fixture, "GET", &chat(&fixture, "details"), Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let message = &details["messages"][0];
    assert_eq!(message["files"].as_array().unwrap().len(), 2);
    assert!(["waiting", "arrived"].contains(&message["state"].as_str().unwrap()));
    for hidden in [
        "did:key",
        "sha256:",
        "principal",
        "session",
        "/Users",
        "localhost:",
    ] {
        let text = details["messages"].to_string();
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    let id = message["message_id"].as_str().unwrap();
    // The page of today reads the same message, with words in place of none.
    let (_, read) = ask(&fixture, "GET", &chat(&fixture, "messages"), Body::empty()).await;
    assert_eq!(read["messages"][0]["text"], "2 files");

    for (file, kind, how, expected) in [
        (file, "image/jpeg", "inline", photo.as_slice()),
        (
            page["id"].as_str().unwrap(),
            "application/octet-stream",
            "attachment",
            b"<script>alert(1)</script>".as_slice(),
        ),
    ] {
        let uri = format!(
            "{BASE}{}",
            chat(&fixture, &format!("messages/{id}/files/{file}"))
        );
        let request = direct_api_request(Some(&fixture.chat_token), "GET", &uri, Body::empty());
        let response = fixture.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers().clone();
        assert_eq!(headers["content-type"], kind);
        assert_eq!(headers["content-disposition"], how);
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(
            headers["content-length"],
            expected.len().to_string().as_str()
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(bytes == expected);
    }
    let delete = json!({"do": "delete", "message_id": id}).to_string();
    let (status, _) = ask(
        &fixture,
        "POST",
        &chat(&fixture, "mark"),
        Body::from(delete),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, details) = ask(&fixture, "GET", &chat(&fixture, "details"), Body::empty()).await;
    assert_eq!(details["messages"], json!([]));
    let gone = chat(&fixture, &format!("messages/{id}/files/{file}"));
    let (status, _) = ask(&fixture, "GET", &gone, Body::empty()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// Over two real endpoints. The friend's Home is off when the photo is sent.
#[tokio::test]
async fn a_photo_sent_while_the_friends_home_is_off_arrives_when_it_is_back() {
    let fixture = direct_api_route_fixture().await;
    wait_for_direct_peer_ready(&fixture.peer, &fixture.peer._remote_node).await;
    fixture.peer._remote_node.endpoint.close().await;
    let photo = jpeg(600_000);
    let path = chat(&fixture, "files?name=beach.jpg");
    let (status, kept) = ask(&fixture, "POST", &path, Body::from(photo.clone())).await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    let body = json!({"request_id": "photo-1", "text": "look", "files": [kept["id"]]});
    let body = Body::from(body.to_string());
    let (_, sent) = ask(&fixture, "POST", &chat(&fixture, "send"), body).await;
    assert_eq!(sent, json!({"status": "waiting"}));
    let state = || async {
        let (_, details) = ask(&fixture, "GET", &chat(&fixture, "details"), Body::empty()).await;
        details["messages"][0]["state"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(state().await, "waiting");
    let now = crate::auth::now_ts();
    let remote_chat = &fixture.peer.remote_chat;
    assert!(remote_chat.details(None, now).unwrap().messages.is_empty());

    // A Home reads a request as long as a part of a photo only from somebody it
    // knows. The people of this friend's Home are not in the fixture, so its
    // owner has allowed the sender.
    let friends_home = fixture.dir.path().join("direct-api-remote-restarted");
    std::fs::create_dir_all(&friends_home).unwrap();
    let (key, _) = elastos_identity::load_or_create_did(fixture.dir.path()).unwrap();
    let key = elastos_runtime::signature::SigningKey::from_bytes(&key.to_bytes());
    let sender = crate::crypto::encode_signing_key_did(&key);
    let action = crate::operator_control::grantable_actions()[0];
    crate::operator_control::grant_peer_action(&friends_home, &sender, action).unwrap();
    let restarted = crate::carrier::start_isolated_carrier_node_with_registry(
        &fixture.peer.remote_key,
        &crate::crypto::encode_signing_key_did(&fixture.peer.remote_key),
        friends_home,
        Some(Arc::downgrade(&fixture.peer.remote_registry)),
    )
    .await
    .unwrap();
    wait_for_direct_peer_ready(&fixture.peer, &restarted).await;
    let messages = fixture.peer.service.direct_message_service();
    // The friend's Home is heard from, so the pause after the failed try ends.
    messages.heard_from(&fixture.peer.conversation_id);
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while state().await != "arrived" {
            messages.deliver_waiting(crate::auth::now_ts());
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the photo did not arrive");
    let arrived = remote_chat.details(None, now).unwrap();
    assert_eq!(arrived.messages.len(), 1);
    assert_eq!(arrived.messages[0].text, "look");
    let file = &arrived.messages[0].files[0];
    let open = remote_chat
        .open_file(&arrived.messages[0].message_id, &file.id)
        .unwrap();
    let bytes: Vec<u8> = (0..open.parts())
        .flat_map(|part| open.read(part).unwrap())
        .collect();
    assert!(bytes == photo);
}

#[tokio::test]
async fn words_sent_from_the_page_are_found_and_quiet_hours_are_kept() {
    let fixture = direct_api_route_fixture().await;
    let conversation = fixture.peer.conversation_id.clone();
    direct_send(
        &fixture,
        json!({"request_id": "m-1", "conversation_id": conversation, "text": "Lake on Sunday"}),
    )
    .await;
    let (_, found) = ask(
        &fixture,
        "GET",
        &chat(&fixture, "search?words=lake"),
        Body::empty(),
    )
    .await;
    assert_eq!(found["count"], 1);
    assert_eq!(found["messages"][0]["text"], "Lake on Sunday");
    let first = found["messages"][0]["message_id"].clone();
    let answer = json!({"request_id": "m-2", "text": "or Monday", "reply_to": first});
    let (status, _) = ask(
        &fixture,
        "POST",
        &chat(&fixture, "send"),
        Body::from(answer.to_string()),
    )
    .await;
    assert!(status.is_success());
    let (_, details) = ask(&fixture, "GET", &chat(&fixture, "details"), Body::empty()).await;
    assert_eq!(details["messages"][1]["answers"]["text"], "Lake on Sunday");
    assert_eq!(details["messages"][1]["answers"]["own"], true);

    let (_, before) = ask(&fixture, "GET", "/overview", Body::empty()).await;
    assert_eq!(before.get("quiet_hours"), None);
    let night = json!({"hours": {"from": 1320, "to": 420}});
    let (status, _) = ask(
        &fixture,
        "POST",
        "/quiet-hours",
        Body::from(night.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, kept) = ask(&fixture, "GET", "/overview", Body::empty()).await;
    assert_eq!(kept["quiet_hours"], json!({"from": 1320, "to": 420}));
    let wrong = json!({"hours": {"from": 1500, "to": 420}});
    let (status, _) = ask(
        &fixture,
        "POST",
        "/quiet-hours",
        Body::from(wrong.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = ask(
        &fixture,
        "POST",
        "/quiet-hours",
        Body::from("{\"hours\":null}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, off) = ask(&fixture, "GET", "/overview", Body::empty()).await;
    assert_eq!(off.get("quiet_hours"), None);
}

/// Every new route asks for Chat's own launch, and opens only this person's
/// chats.
#[tokio::test]
async fn the_routes_of_a_chat_open_for_chat_alone() {
    let fixture = direct_api_route_fixture().await;
    let own = |rest: &str| format!("{BASE}{}", chat(&fixture, rest));
    let send = json!({"request_id": "m-1", "text": "hi"}).to_string();
    let routes = [
        ("GET", format!("{BASE}/overview"), String::new()),
        (
            "POST",
            format!("{BASE}/quiet-hours"),
            json!({"hours": null}).to_string(),
        ),
        ("GET", own("details"), String::new()),
        ("GET", own("search?words=a"), String::new()),
        ("POST", own("mark"), json!({"do": "read"}).to_string()),
        ("POST", own("send"), send.clone()),
        ("POST", own("files?name=a"), "bytes".to_string()),
        (
            "POST",
            own("files/from-library"),
            json!({"uri": "localhost://x"}).to_string(),
        ),
        ("GET", own("messages/a/files/b"), String::new()),
    ];
    for (method, uri, body) in &routes {
        for (token, expected) in [
            (None, StatusCode::FORBIDDEN),
            (
                Some(fixture.wrong_capsule_token.as_str()),
                StatusCode::UNAUTHORIZED,
            ),
        ] {
            let request = direct_api_request(token, method, uri, Body::from(body.clone()));
            let response = fixture.app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{method} {uri}");
        }
    }
    for (method, rest, body) in [
        ("GET", "details", String::new()),
        ("POST", "send", send),
        ("POST", "files?name=a", "bytes".to_string()),
        ("POST", "mark", json!({"do": "read"}).to_string()),
    ] {
        let uri = format!("/conversations/direct%3Aother/{rest}");
        let (status, _) = ask(&fixture, method, &uri, Body::from(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{rest}");
    }
}

#[tokio::test]
async fn a_library_file_goes_into_a_chat_and_is_published_nowhere() {
    let fixture = direct_api_route_fixture().await;
    let root = fixture.peer.store.localhost_root().to_string();
    let write = |place: &str| {
        let uri = format!("{root}/{place}");
        let path =
            elastos_common::localhost::rooted_localhost_fs_path(fixture.dir.path(), &uri).unwrap();
        crate::auth::write_principal_root_object(
            fixture.dir.path(),
            fixture.peer.store.principal_id(),
            &root,
            &uri,
            &path,
            &jpeg(20_000),
        )
        .unwrap();
        uri
    };
    let take = |uri: String| {
        let fixture = &fixture;
        async move {
            let body = json!({"uri": uri}).to_string();
            ask(
                fixture,
                "POST",
                &chat(fixture, "files/from-library"),
                Body::from(body),
            )
            .await
        }
    };
    let (status, kept) = take(write("Pictures/beach.jpg")).await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(
        (&kept["name"], &kept["photo"]),
        (&json!("beach.jpg"), &json!(true))
    );
    let (status, refused) = take(write(".AppData/ElastOS/Notes/secret.jpg")).await;
    assert_eq!(
        (status, &refused["code"]),
        (StatusCode::BAD_REQUEST, &json!("not_allowed_here"))
    );
    let (status, refused) = take(format!("{root}/Pictures/gone.jpg")).await;
    assert_eq!(
        (status, &refused["code"]),
        (StatusCode::NOT_FOUND, &json!("not_found"))
    );
}
