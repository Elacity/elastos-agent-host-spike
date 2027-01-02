#![cfg(unix)]

use super::*;

struct DirectApiRouteFixture {
    dir: tempfile::TempDir,
    app: Router,
    chat_token: String,
    chat_context: HomeLaunchTokenContext,
    wrong_capsule_token: String,
    system_token: String,
    session_id: String,
    profile: crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    peer: crate::collaboration_discovery_runtime::tests::DirectGatewayPeerFixture,
}

async fn direct_api_route_fixture() -> DirectApiRouteFixture {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("Local Person"));
    let protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let (identity_key, _) = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let local_key = elastos_runtime::signature::SigningKey::from_bytes(&identity_key.to_bytes());
    let profile = crate::collaboration_profile_authority::update_profile_authority(
        dir.path(),
        &authority.principal_id,
        &protection.localhost_root,
        &authority.proof_binding_id,
        "Local Person",
        None,
        crate::auth::now_ts(),
    )
    .unwrap();
    let peer = crate::collaboration_discovery_runtime::tests::direct_gateway_peer_fixture(
        dir.path(),
        &authority.principal_id,
        &protection.localhost_root,
        &local_key,
        &profile,
    )
    .await;
    peer.service
        .register_sync_context(
            peer.store.clone(),
            profile.clone(),
            &authority.session_id,
            Some(&authority.proof_binding_id),
            &authority.grant_id,
            crate::auth::now_ts(),
        )
        .unwrap();
    let mut state = test_state(dir.path());
    state.collaboration_discovery_service = Some(peer.service.clone());
    let app = gateway_router(state);
    // Mint the chat window token the way the shell does: a projection token
    // under Home authority against the person's real session grant, which
    // enumerates authority actors ("home"), never the executable capsule.
    let chat_token = issue_home_projection_launch_token_with_context(
        dir.path(),
        CHAT_ROOM_CAPSULE_ID,
        CHAT_ROOM_CAPSULE_ID,
        &HomeLaunchTokenContext::for_test(
            authority.principal_id.clone(),
            authority.session_id.clone(),
            Some(authority.proof_binding_id.clone()),
            authority.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        ),
    )
    .unwrap();
    let mut chat_headers = HeaderMap::new();
    chat_headers.insert(HOST, HeaderValue::from_static("localhost:61180"));
    chat_headers.insert("origin", HeaderValue::from_static("null"));
    chat_headers.insert(
        "x-elastos-home-token",
        HeaderValue::from_str(&chat_token).unwrap(),
    );
    let chat_context =
        require_home_launch_token_context(dir.path(), &chat_headers, CHAT_ROOM_CAPSULE_ID).unwrap();
    let session_id = chat_context.session_id.clone();
    DirectApiRouteFixture {
        profile: profile.clone(),
        dir,
        app,
        chat_token,
        chat_context,
        wrong_capsule_token: authority.people_token,
        system_token: authority.system_token,
        session_id,
        peer,
    }
}

fn direct_api_request(token: Option<&str>, method: &str, uri: &str, body: Body) -> Request<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(HOST, "localhost:61180")
        .header("origin", "null");
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    request
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .unwrap()
}

async fn json_response(response: Response) -> serde_json::Value {
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()
}

/// A contact hands over their ID from after an exchange: they wait for that key
/// at once, though nobody needs to be asked.
#[tokio::test]
async fn a_contact_whose_new_id_is_added_waits_for_its_key() {
    let fixture = direct_api_route_fixture().await;
    let contact = fixture.peer.store.snapshot().unwrap().contacts()[0].clone();
    let new_key = crate::crypto::encode_signing_key_did(&fixture.peer.remote_key);
    let id = crate::identity_renewal::shared_id(contact.remote_profile_did(), &new_key);
    let response = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.wrong_capsule_token),
            "POST",
            "/api/apps/people/contacts/request",
            Body::from(serde_json::json!({ "profile_id": id }).to_string()),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_response(response).await["status"], "on_hold");
    let snapshot = fixture.peer.store.snapshot().unwrap();
    assert!(snapshot.contacts().is_empty());
    assert_eq!(snapshot.on_hold(), [contact]);
}

/// The same in the People app: it offers that step for a contact, and says before
/// it what it does. A wrong key can be put right the same way.
#[tokio::test]
async fn the_people_app_takes_the_new_id_of_a_contact() {
    use crate::api::people_app::{answer, PeopleCall};
    let fixture = direct_api_route_fixture().await;
    let contact = fixture.peer.store.snapshot().unwrap().contacts()[0].clone();
    let mut state = test_state(fixture.dir.path());
    state.collaboration_discovery_service = Some(fixture.peer.service.clone());
    let token = &fixture.wrong_capsule_token;
    let context = &require_carried_home_launch_token(fixture.dir.path(), token, &["people"])
        .unwrap()
        .context;
    let state = &state;
    let ask = |op: &'static str, id: String| async move {
        let call = PeopleCall::read(op, serde_json::json!({ "id": id })).unwrap();
        let now = std::time::Instant::now();
        let answered = answer(state, context, &call, now, || false, || true).await;
        assert_eq!(answered["status"], "ok", "{answered}");
        let said = answered["data"]["message"].as_str().unwrap().to_string();
        (said, answered["data"]["new"] == true)
    };
    let did = contact.remote_profile_did();
    let known = "Remote Person is already a contact.".to_string();
    assert_eq!(ask("look", did.to_string()).await, (known, false));

    let key =
        || crate::crypto::encode_signing_key_did(&elastos_runtime::signature::generate_keypair().0);
    let (wrong, right) = (key(), key());
    let id = |key: &str| crate::identity_renewal::shared_id(did, key);
    for (key, who) in [
        (&wrong, "Remote Person is already a contact, but not with this key. Call them and ask whether it is theirs. You cannot write to each other until their Home shows it."),
        (&right, "Remote Person is on hold until their new key is confirmed. Call them and ask whether it is the one in this ID."),
    ] {
        let before = fixture.peer.store.snapshot().unwrap();
        let end = |did: &str| did[did.len() - 6..].to_string();
        let told = format!(
            "{who} Their ID ends in {}, and the key in it ends in {}. If both are right, send the request.",
            end(did),
            end(key)
        );
        assert_eq!(ask("look", id(key)).await, (told, true));
        assert_eq!(fixture.peer.store.snapshot().unwrap(), before);

        let waits = "Home waits for this key now. You can write to each other as soon as Remote Person's Home shows it.";
        assert_eq!(ask("add", id(key)).await.0, waits);
        assert_eq!(ask("look", id(key)).await, (waits.to_string(), false));
        let read = fixture.peer.store.read_only_snapshot().unwrap();
        assert!(read.expects_identity_key(did, key, None));
        let snapshot = fixture.peer.store.snapshot().unwrap();
        assert!(snapshot.contacts().is_empty());
        assert_eq!(snapshot.on_hold(), std::slice::from_ref(&contact));
    }
    let read = fixture.peer.store.read_only_snapshot().unwrap();
    assert!(!read.expects_identity_key(did, &wrong, None));
}

/// Nothing goes out through Community when a contact's new key is taken down, so
/// that works after Leave Community too. Anybody else still needs a request, and
/// a refusal leaves nothing about the key in their ID behind.
#[tokio::test]
async fn a_home_that_left_community_takes_the_new_id_of_a_contact() {
    let fixture = direct_api_route_fixture().await;
    let contact = fixture.peer.store.snapshot().unwrap().contacts()[0].clone();
    let membership = crate::collaboration_release_network::CommunityMembership::load(
        fixture.dir.path(),
        "left-community",
    )
    .unwrap();
    membership.set_joined(false).unwrap();
    let service = fixture.peer.service.clone();
    let mut state = test_state(fixture.dir.path());
    state.collaboration_discovery_service =
        Some(service.with_community_membership(Arc::new(membership)));
    let app = gateway_router(state);
    let post = |step: &'static str, id: String| {
        let request = direct_api_request(
            Some(&fixture.wrong_capsule_token),
            "POST",
            &format!("/api/apps/people/contacts/{step}"),
            Body::from(serde_json::json!({ "profile_id": id }).to_string()),
        );
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        }
    };
    let key =
        || crate::crypto::encode_signing_key_did(&elastos_runtime::signature::generate_keypair().0);
    let did = contact.remote_profile_did();
    let (stranger, wrong, right) = (key(), key(), key());
    let id = |did: &str, key: &str| crate::identity_renewal::shared_id(did, key);

    let left = crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL;
    for id in [stranger.clone(), id(&stranger, &wrong)] {
        for step in ["look", "request"] {
            let refused = (StatusCode::CONFLICT, left.to_string());
            assert_eq!(post(step, id.clone()).await, refused, "{step} {id}");
        }
    }
    let read = fixture.peer.store.read_only_snapshot().unwrap();
    assert!(!read.expects_identity_key(&stranger, &wrong, None));

    for step in ["look", "request"] {
        let (status, body) = post(step, did.to_string()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains("Remote Person is already a contact."),
            "{body}"
        );
    }
    // The second one puts a wrong key right.
    for key in [&wrong, &right] {
        for (step, said) in [
            ("look", "\"new\""),
            ("request", "\"on_hold\""),
            ("look", "\"on_hold\""),
        ] {
            let (status, body) = post(step, id(did, key)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(body.contains(said), "{step}: {body}");
        }
        let read = fixture.peer.store.read_only_snapshot().unwrap();
        assert!(read.expects_identity_key(did, key, None));
        let snapshot = fixture.peer.store.snapshot().unwrap();
        assert_eq!(snapshot.on_hold(), std::slice::from_ref(&contact));
    }
}

async fn wait_for_direct_peer_ready(
    peer: &crate::collaboration_discovery_runtime::tests::DirectGatewayPeerFixture,
    remote_node: &crate::carrier::CarrierNode,
) {
    // Use delivery's bare peer-id lookup and FileHandler stream path. A
    // transport handshake alone does not prove the peer can answer a stream.
    let remote_addr =
        crate::carrier::tests::wait_for_direct_endpoint_addr(&remote_node.endpoint).await;
    peer._local_node
        .memory_lookup
        .set_endpoint_info(remote_addr.clone());
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let provider_ready = peer.remote_registry.schemes().await.iter().any(|scheme| {
                scheme == crate::collaboration_direct_messages::DIRECT_MESSAGE_PROVIDER_SCHEME
            });
            if provider_ready {
                let stream_ready = match crate::carrier::CarrierClient::connect_resolved_peer(
                    &peer._local_node.endpoint,
                    remote_addr.id,
                    1,
                )
                .await
                {
                    Ok(client) => client.release_head().await.is_ok(),
                    Err(_) => false,
                };
                if stream_ready {
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("direct peer readiness exceeded 10s: provider/peer-id lookup/FileHandler round trip");
}

async fn direct_send(
    fixture: &DirectApiRouteFixture,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "POST",
            "/api/apps/chat-room/direct/messages/send",
            Body::from(body.to_string()),
        ))
        .await
        .unwrap();
    let status = response.status();
    (status, json_response(response).await)
}

// Repeating the same request keeps its durable envelope and receipt identity.
// A ready stream can still hit delivery's bounded wait under concurrent load.
async fn direct_send_settled(
    fixture: &DirectApiRouteFixture,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut attempts = 0;
    let mut last = None;
    loop {
        attempts += 1;
        let response = tokio::time::timeout_at(deadline, direct_send(fixture, body.clone()))
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "direct send exceeded 15s after {attempts} attempts; last response: {last:?}"
                )
            });
        if response != (StatusCode::ACCEPTED, json!({"status":"pending"})) {
            return response;
        }
        last = Some(response);
        assert!(
            tokio::time::Instant::now() < deadline,
            "direct send exceeded 15s after {attempts} attempts; last response: {last:?}"
        );
        tokio::time::sleep_until(
            deadline.min(tokio::time::Instant::now() + std::time::Duration::from_millis(100)),
        )
        .await;
    }
}

/// Search of Home opens Chat with a word, and Chat asks this for its person.
#[tokio::test]
async fn chat_finds_words_in_the_messages_of_its_person() {
    let fixture = direct_api_route_fixture().await;
    let direct = fixture.peer.service.direct_message_service();
    let me = fixture.peer.store.local_profile_did().to_string();
    let contacts = fixture.peer.store.snapshot().unwrap();
    let remote = contacts.contacts()[0].remote_presence_device_did();
    let now = crate::auth::now_ts();
    for (index, text) in [
        "The rent goes up",
        "Dinner on Friday?",
        "Rent is paid, thanks",
    ]
    .into_iter()
    .enumerate()
    {
        let (id, at) = (format!("find-{index}"), now - 300 + index as u64);
        direct
            .persist_outgoing_for_test(&me, &id, &fixture.peer.conversation_id, remote, text, at)
            .unwrap();
    }
    let unread =
        || crate::notifications::unread_direct_message_conversations(fixture.dir.path(), &me);
    let unread_before = unread().unwrap();
    let ask = |token: Option<&str>, body: serde_json::Value| {
        let body = Body::from(body.to_string());
        let request = direct_api_request(token, "POST", "/api/apps/chat-room/find", body);
        fixture.app.clone().oneshot(request)
    };
    let found = ask(Some(&fixture.chat_token), json!({"text": "RENT"})).await;
    let found = found.unwrap();
    assert_eq!(found.status(), StatusCode::OK);
    let found = json_response(found).await;
    assert_eq!(found["found"], 2, "{found}");
    // The newest first, with the conversation that it opens and the id that the
    // message has there.
    let uri = format!(
        "/api/apps/chat-room/direct/conversations/{}/messages?mark_read=false",
        fixture.peer.conversation_id
    );
    let opened = direct_api_request(Some(&fixture.chat_token), "GET", &uri, Body::empty());
    let opened = json_response(fixture.app.clone().oneshot(opened).await.unwrap()).await;
    assert_eq!(opened["messages"][2]["text"], "Rent is paid, thanks");
    assert_eq!(
        found["messages"][0],
        json!({
            "id": opened["messages"][2]["message_id"],
            "conversation_id": fixture.peer.conversation_id,
            "chat": "Remote Person",
            "from": "",
            "mine": true,
            "text": "Rent is paid, thanks",
            "at": now - 298,
        })
    );
    assert!(!found.to_string().contains("did:key"), "{found}");
    assert_eq!(unread().unwrap(), unread_before);
    let nothing = ask(Some(&fixture.chat_token), json!({"text": " "})).await;
    assert_eq!(json_response(nothing.unwrap()).await["found"], 0);
    // No other app, and nobody without a token.
    for token in [None, Some(fixture.wrong_capsule_token.as_str())] {
        let refused = ask(token, json!({"text": "rent"})).await.unwrap();
        assert!(!refused.status().is_success());
    }
}

#[tokio::test]
async fn direct_api_auth_list_and_message_projection_are_bounded_and_redacted() {
    let fixture = direct_api_route_fixture().await;
    for token in [None, Some(fixture.wrong_capsule_token.as_str())] {
        let response = fixture
            .app
            .clone()
            .oneshot(direct_api_request(
                token,
                "GET",
                "/api/apps/chat-room/direct/conversations",
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            if token.is_none() {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNAUTHORIZED
            }
        );
    }
    let expired_token = issue_expired_home_projection_token_with_context(
        fixture.dir.path(),
        CHAT_ROOM_CAPSULE_ID,
        &fixture.chat_context,
    )
    .unwrap();
    let expired = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&expired_token),
            "GET",
            "/api/apps/chat-room/direct/conversations",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(expired.status(), StatusCode::FORBIDDEN);

    let list = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            "/api/apps/chat-room/direct/conversations",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let list = json_response(list).await;
    assert_eq!(list["conversations"].as_array().unwrap().len(), 1);
    assert_eq!(
        list["conversations"][0],
        json!({
            "conversation_id": fixture.peer.conversation_id,
            "display_name": "Remote Person",
            "removed": false,
            "unread": false,
        })
    );
    let list_text = list.to_string();
    for forbidden in [
        "did:key",
        "device",
        "principal",
        "session",
        "provider",
        "route",
    ] {
        assert!(!list_text.contains(forbidden));
    }

    let direct = fixture.peer.service.direct_message_service();
    let local_profile_did = fixture.peer.store.local_profile_did().to_string();
    let remote_did = fixture.peer.store.snapshot().unwrap().contacts()[0]
        .remote_presence_device_did()
        .to_string();
    let now = crate::auth::now_ts();
    for index in 0..201 {
        direct
            .persist_outgoing_for_test(
                &local_profile_did,
                &format!("read-model-{index:03}"),
                &fixture.peer.conversation_id,
                &remote_did,
                &format!("message {index}"),
                now - 300 + index,
            )
            .unwrap();
    }
    let group_before = room_store_snapshot(fixture.dir.path());
    let messages = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            &format!(
                "/api/apps/chat-room/direct/conversations/{}/messages",
                fixture.peer.conversation_id
            ),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(messages.status(), StatusCode::OK);
    let messages = json_response(messages).await;
    assert_eq!(messages["messages"].as_array().unwrap().len(), 200);
    let message = &messages["messages"][0];
    assert_eq!(
        message
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec![
            "created_at",
            "delivery_state",
            "direction",
            "message_id",
            "text",
        ]
    );
    let message_text = messages.to_string();
    for forbidden in [
        "did:key",
        "signature",
        "receipt",
        "envelope",
        "carrier",
        "provider",
        "route",
    ] {
        assert!(!message_text.contains(forbidden));
    }
    // The list shows the newest message of each person, and only to a page that
    // asks for it: a released Chat page refuses a field that it does not know.
    for (query, last) in [
        ("", serde_json::Value::Null),
        ("?community_status=true", serde_json::Value::Null),
        (
            "?community_status=true&last_messages=true",
            json!({"text": "message 200", "created_at": now - 100, "outgoing": true}),
        ),
    ] {
        let list = fixture
            .app
            .clone()
            .oneshot(direct_api_request(
                Some(&fixture.chat_token),
                "GET",
                &format!("/api/apps/chat-room/direct/conversations{query}"),
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        let list = json_response(list).await;
        assert_eq!(list["conversations"][0]["last"], last, "{query}");
        let fields = list["conversations"][0].as_object().unwrap().len();
        assert_eq!(fields, 4 + usize::from(!last.is_null()), "{query}");
    }
    assert_eq!(room_store_snapshot(fixture.dir.path()), group_before);

    wait_for_direct_peer_ready(&fixture.peer, &fixture.peer._remote_node).await;
    let settled_send = json!({
        "request_id": "read-model-settled",
        "conversation_id": fixture.peer.conversation_id,
        "text": "verified delivery"
    });
    let (status, body) = direct_send_settled(&fixture, settled_send.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"status":"receipt_settled"}));
    let retained_records = direct
        .records_for_test(&local_profile_did, crate::auth::now_ts())
        .unwrap();
    assert_eq!(retained_records.len(), 202);
    assert!(retained_records
        .iter()
        .any(|record| !record.incoming && record.receipt_settled));

    crate::auth::revoke_session_grant(
        &home_launch_auth_data_dir(fixture.dir.path()),
        &fixture.session_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    let mut settled_retry = settled_send;
    settled_retry["retry_existing"] = json!(true);
    for (method, uri, body) in [
        (
            "GET",
            "/api/apps/chat-room/direct/conversations".to_string(),
            Body::empty(),
        ),
        (
            "GET",
            format!(
                "/api/apps/chat-room/direct/conversations/{}/messages?retry_details=true&mark_read=false",
                fixture.peer.conversation_id
            ),
            Body::empty(),
        ),
        (
            "POST",
            "/api/apps/chat-room/direct/messages/send".to_string(),
            Body::from(
                json!({
                    "request_id": "revoked-fresh-send",
                    "conversation_id": fixture.peer.conversation_id,
                    "text": "new delivery"
                })
                .to_string(),
            ),
        ),
        (
            "POST",
            "/api/apps/chat-room/direct/messages/send".to_string(),
            Body::from(settled_retry.to_string()),
        ),
    ] {
        let revoked = fixture
            .app
            .clone()
            .oneshot(direct_api_request(
                Some(&fixture.chat_token),
                method,
                &uri,
                body,
            ))
            .await
            .unwrap();
        assert_eq!(revoked.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        let revoked_body = axum::body::to_bytes(revoked.into_body(), 8 * 1024)
            .await
            .unwrap();
        assert_eq!(
            revoked_body.as_ref(),
            b"Gateway request requires an admitted host and caller",
            "{method} {uri}"
        );
    }
    // Runtime retains the person's signed delivery history and verified
    // receipt. The revoked Home session cannot read, send or retry it.
    assert_eq!(
        direct
            .records_for_test(&local_profile_did, crate::auth::now_ts())
            .unwrap(),
        retained_records
    );
    assert_eq!(room_store_snapshot(fixture.dir.path()), group_before);
}

#[tokio::test]
async fn direct_api_send_is_strict_idempotent_and_contact_gated() {
    let fixture = direct_api_route_fixture().await;
    wait_for_direct_peer_ready(&fixture.peer, &fixture.peer._remote_node).await;
    let direct = fixture.peer.service.direct_message_service();
    let local_profile_did = fixture.peer.store.local_profile_did().to_string();
    let conversation_id = fixture.peer.conversation_id.clone();
    let group_before = room_store_snapshot(fixture.dir.path());
    let before = direct
        .records_for_test(&local_profile_did, crate::auth::now_ts())
        .unwrap();

    let malformed = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "POST",
            "/api/apps/chat-room/direct/messages/send",
            Body::from("{"),
        ))
        .await
        .unwrap();
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    for invalid in [
        json!({"request_id":"","conversation_id":conversation_id,"text":"hello"}),
        json!({"request_id":"strict-request","conversation_id":conversation_id,"text":""}),
        json!({
            "request_id":"strict-request",
            "conversation_id":conversation_id,
            "text":"hello",
            "device_did":"did:key:caller",
            "profile_did":"did:key:caller",
            "network_id":"caller-network",
            "provider":"caller-provider",
            "route":"caller-route"
        }),
        json!({
            "request_id":"strict-request",
            "conversation_id":conversation_id,
            "text":"x".repeat(8 * 1024 + 1)
        }),
    ] {
        assert_eq!(
            direct_send(&fixture, invalid).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let substituted = json!({
        "request_id":"strict-request",
        "conversation_id":"direct:v1:substituted",
        "text":"hello"
    });
    assert_eq!(
        direct_send(&fixture, substituted).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        direct
            .records_for_test(&local_profile_did, crate::auth::now_ts())
            .unwrap(),
        before
    );

    let exact = json!({
        "request_id":"strict-request",
        "conversation_id":conversation_id,
        "text":"hello"
    });
    let (status, body) = direct_send_settled(&fixture, exact.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"status":"receipt_settled"}));
    let first_records = direct
        .records_for_test(&local_profile_did, crate::auth::now_ts())
        .unwrap();
    assert_eq!(
        first_records
            .iter()
            .filter(|record| !record.incoming)
            .count(),
        1
    );
    assert!(first_records.iter().all(|record| record.receipt_settled));
    assert_eq!(direct_send(&fixture, exact).await.0, StatusCode::OK);
    assert_eq!(
        direct
            .records_for_test(&local_profile_did, crate::auth::now_ts())
            .unwrap(),
        first_records
    );
    assert_eq!(
        direct_send(
            &fixture,
            json!({
                "request_id":"strict-request",
                "conversation_id":conversation_id,
                "text":"changed"
            }),
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    let contact = fixture.peer.store.snapshot().unwrap().contacts()[0].clone();
    fixture
        .peer
        .service
        .remove_contact(
            &fixture.peer.store,
            &fixture.profile,
            contact.remote_profile_did(),
            crate::auth::now_ts(),
        )
        .await
        .unwrap();
    // The declared read policy keeps history readable after removal — a
    // removed relationship owns its conversation instead of orphaning it.
    let readable = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            &format!("/api/apps/chat-room/direct/conversations/{conversation_id}/messages"),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(readable.status(), StatusCode::OK);
    let listed = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            "/api/apps/chat-room/direct/conversations",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = json_response(listed).await;
    let listed_conversation = listed["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|conversation| conversation["conversation_id"] == conversation_id)
        .expect("removed conversation stays listed");
    assert_eq!(listed_conversation["removed"], true);
    assert_eq!(
        direct_send(
            &fixture,
            json!({
                "request_id":"after-remove",
                "conversation_id":conversation_id,
                "text":"blocked"
            }),
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        direct
            .records_for_test(&local_profile_did, crate::auth::now_ts())
            .unwrap(),
        first_records
    );
    assert_eq!(room_store_snapshot(fixture.dir.path()), group_before);
}

#[tokio::test]
async fn direct_api_pending_retry_settles_the_same_durable_envelope() {
    let fixture = direct_api_route_fixture().await;
    wait_for_direct_peer_ready(&fixture.peer, &fixture.peer._remote_node).await;
    fixture.peer._remote_node.endpoint.close().await;
    let direct = fixture.peer.service.direct_message_service();
    let local_profile_did = fixture.peer.store.local_profile_did().to_string();
    let body = json!({
        "request_id":"pending-request",
        "conversation_id":fixture.peer.conversation_id,
        "text":"retry me"
    });
    let (status, response) = direct_send(&fixture, body.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{response}");
    assert_eq!(response, json!({"status":"pending"}));
    let pending = direct
        .records_for_test(&local_profile_did, crate::auth::now_ts())
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert!(!pending[0].receipt_settled);
    let exact_envelope = pending[0].envelope_bytes.clone();

    let remote_did = crate::crypto::encode_signing_key_did(&fixture.peer.remote_key);
    let restarted = crate::carrier::start_isolated_carrier_node_with_registry(
        &fixture.peer.remote_key,
        &remote_did,
        // The same Home comes back: only it has the key of the person who receives.
        fixture.dir.path().join("direct-api-remote"),
        Some(Arc::downgrade(&fixture.peer.remote_registry)),
    )
    .await
    .unwrap();
    wait_for_direct_peer_ready(&fixture.peer, &restarted).await;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let now = crate::auth::now_ts();
            direct.retry_pending(&local_profile_did, now).await.unwrap();
            // What waits goes out through the ordered pass.
            direct.heard_from(&fixture.peer.conversation_id);
            direct.deliver_waiting_to_the_end(now).await;
            let records = direct.records_for_test(&local_profile_did, now).unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].envelope_bytes, exact_envelope);
            if records[0].receipt_settled {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("direct retry_pending did not settle within 30s");
    let settled = direct
        .records_for_test(&local_profile_did, crate::auth::now_ts())
        .unwrap();
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].envelope_bytes, exact_envelope);
    assert!(settled[0].receipt_settled);
    let app = fixture.chat_app();
    let conversation = &fixture.peer.conversation_id;
    let news = app.news(conversation, true).await;
    assert_eq!(app.rows(&news, conversation).await[0]["state"], "arrived");
    assert_eq!(direct_send(&fixture, body).await.0, StatusCode::OK);
    assert_eq!(
        direct
            .records_for_test(&local_profile_did, crate::auth::now_ts())
            .unwrap(),
        settled
    );
}

/// Home starts again while Chat stays open. Chat says that Home keeps trying,
/// and nobody opens an app: what Chat asks all the time is enough for it.
#[tokio::test]
async fn a_message_that_waits_goes_out_after_home_has_started_again() {
    let fixture = direct_api_route_fixture().await;
    wait_for_direct_peer_ready(&fixture.peer, &fixture.peer._remote_node).await;
    fixture.peer._remote_node.endpoint.close().await;
    let service = &fixture.peer.service;
    let local_profile_did = fixture.peer.store.local_profile_did().to_string();
    let waits = json!({
        "request_id":"waits-over-a-restart",
        "conversation_id":fixture.peer.conversation_id,
        "text":"are you there?"
    });
    let (status, response) = direct_send(&fixture, waits).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{response}");

    service.forget_sync_contexts_for_test();
    let remote_did = crate::crypto::encode_signing_key_did(&fixture.peer.remote_key);
    let back = crate::carrier::start_isolated_carrier_node_with_registry(
        &fixture.peer.remote_key,
        &remote_did,
        fixture.dir.path().join("direct-api-remote-back"),
        Some(Arc::downgrade(&fixture.peer.remote_registry)),
    )
    .await
    .unwrap();
    wait_for_direct_peer_ready(&fixture.peer, &back).await;
    let listed = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            "/api/apps/chat-room/direct/conversations",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut now = crate::auth::now_ts();
        loop {
            service.sync_registered_contexts_once(now).await;
            let direct = service.direct_message_service();
            let sent = direct.records_for_test(&local_profile_did, now).unwrap();
            assert_eq!(sent.len(), 1);
            if sent[0].receipt_settled {
                break;
            }
            // Later than any pause between two tries.
            now += 60;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("nobody tried again");
}

#[tokio::test]
async fn direct_api_authority_configuration_and_corruption_fail_closed() {
    let fixture = direct_api_route_fixture().await;

    let unconfigured = gateway_router(test_state(fixture.dir.path()));
    let invalid_authority = unconfigured
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.wrong_capsule_token),
            "GET",
            "/api/apps/chat-room/direct/conversations",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(invalid_authority.status(), StatusCode::UNAUTHORIZED);
    let missing_service = unconfigured
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            "/api/apps/chat-room/direct/conversations",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(missing_service.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        json_response(missing_service).await,
        json!({
            "error": "direct messaging is unavailable on this Home",
            "code": "direct_service_unavailable"
        })
    );

    let empty = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(empty.path(), Some("Setup Name"));
    let token = app_token_for_authority(empty.path(), CHAT_ROOM_CAPSULE_ID, &authority);
    let mut state = test_state(empty.path());
    state.collaboration_discovery_service = Some(fixture.peer.service.clone());
    let identity_path = empty.path().join("identity/device.key");
    let identity_before = std::fs::read(&identity_path).unwrap();
    let root =
        crate::auth::store_test_principal_root_protection(empty.path(), &authority.principal_id);
    let profile_uri =
        crate::collaboration_profile_authority::profile_authority_object_uri(&root.localhost_root);
    let profile_path =
        elastos_common::localhost::rooted_localhost_fs_path(empty.path(), &profile_uri).unwrap();
    let contact_path = elastos_common::localhost::rooted_localhost_fs_path(
        empty.path(),
        &format!(
            "{}/.AppData/ElastOS/People/contact-state.json",
            root.localhost_root
        ),
    )
    .unwrap();
    let direct_path = elastos_common::localhost::rooted_localhost_fs_path(
        empty.path(),
        &format!(
            "{}/.AppData/ElastOS/Chat/direct-messages.json",
            root.localhost_root
        ),
    )
    .unwrap();
    let absent_profile = gateway_router(state)
        .oneshot(direct_api_request(
            Some(&token),
            "GET",
            "/api/apps/chat-room/direct/conversations",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(absent_profile.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(std::fs::read(identity_path).unwrap(), identity_before);
    assert!(!profile_path.exists());
    assert!(!contact_path.exists());
    assert!(!direct_path.exists());

    let direct = fixture.peer.service.direct_message_service();
    direct
        .persist_outgoing_for_test(
            fixture.peer.store.local_profile_did(),
            "corrupt-read-model",
            &fixture.peer.conversation_id,
            fixture.peer.store.snapshot().unwrap().contacts()[0].remote_presence_device_did(),
            "stored",
            crate::auth::now_ts(),
        )
        .unwrap();
    let uri = format!(
        "{}/.AppData/ElastOS/Chat/direct-messages.json",
        fixture.peer.store.localhost_root()
    );
    let path =
        elastos_common::localhost::rooted_localhost_fs_path(fixture.dir.path(), &uri).unwrap();
    crate::auth::write_protected_principal_root_object(
        fixture.dir.path(),
        fixture.peer.store.principal_id(),
        fixture.peer.store.localhost_root(),
        &uri,
        &path,
        b"{}",
    )
    .unwrap();
    let corrupt_bytes = std::fs::read(&path).unwrap();
    assert_eq!(
        direct_send(
            &fixture,
            json!({
                "request_id":"corrupt-send",
                "conversation_id":fixture.peer.conversation_id,
                "text":"must not replace corrupt state"
            }),
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(std::fs::read(&path).unwrap(), corrupt_bytes);
    let corrupted = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            &format!(
                "/api/apps/chat-room/direct/conversations/{}/messages",
                fixture.peer.conversation_id
            ),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(corrupted.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let error = json_response(corrupted).await.to_string();
    assert!(!error.contains(fixture.dir.path().to_string_lossy().as_ref()));
    assert!(!error.contains("did:key"));
}

#[tokio::test]
async fn direct_api_unread_dot_and_inbox_entry_belong_to_one_account() {
    let fixture = direct_api_route_fixture().await;
    let data = fixture.dir.path();
    let conversation = fixture.peer.conversation_id.clone();
    let owner = fixture.profile.document().profile_did.clone();
    // Another account on the same Home.
    let other = "did:key:z6MkOtherAccountOnThisHome";
    let inbox_token = issue_home_projection_launch_token_with_context(
        data,
        INBOX_CAPSULE_ID,
        INBOX_CAPSULE_ID,
        &fixture.chat_context,
    )
    .unwrap();
    let unread = |app: Router| {
        let token = fixture.chat_token.clone();
        async move {
            let list = app
                .oneshot(direct_api_request(
                    Some(&token),
                    "GET",
                    "/api/apps/chat-room/direct/conversations",
                    Body::empty(),
                ))
                .await
                .unwrap();
            json_response(list).await["conversations"][0]["unread"].clone()
        }
    };
    let inbox_direct_entries = |app: Router| {
        let token = inbox_token.clone();
        async move {
            let summary = app
                .oneshot(direct_api_request(
                    Some(&token),
                    "GET",
                    "/api/apps/inbox/summary",
                    Body::empty(),
                ))
                .await
                .unwrap();
            assert_eq!(summary.status(), StatusCode::OK);
            json_response(summary).await["notifications"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|entry| entry["kind"] == "direct_message")
                .count()
        }
    };

    // Another account's message alert never shows for this account.
    crate::notifications::upsert_direct_message_notification(
        data,
        other,
        &conversation,
        "Remote Person",
        crate::auth::now_ts(),
    )
    .unwrap();
    assert_eq!(unread(fixture.app.clone()).await, json!(false));
    assert_eq!(inbox_direct_entries(fixture.app.clone()).await, 0);

    // Its own alert shows as a dot and an Inbox entry.
    crate::notifications::upsert_direct_message_notification(
        data,
        &owner,
        &conversation,
        "Remote Person",
        crate::auth::now_ts(),
    )
    .unwrap();
    assert_eq!(unread(fixture.app.clone()).await, json!(true));
    assert_eq!(inbox_direct_entries(fixture.app.clone()).await, 1);

    // Opening the conversation clears only this account's alert.
    let opened = fixture
        .app
        .clone()
        .oneshot(direct_api_request(
            Some(&fixture.chat_token),
            "GET",
            &format!("/api/apps/chat-room/direct/conversations/{conversation}/messages"),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(opened.status(), StatusCode::OK);
    assert_eq!(unread(fixture.app.clone()).await, json!(false));
    assert_eq!(inbox_direct_entries(fixture.app.clone()).await, 0);
    assert!(
        crate::notifications::unread_direct_message_conversations(data, other)
            .unwrap()
            .contains(&conversation)
    );
}

impl DirectApiRouteFixture {
    fn chat_app(&self) -> super::chat_app::App {
        let mut state = test_state(self.dir.path());
        state.collaboration_discovery_service = Some(self.peer.service.clone());
        super::chat_app::App::of(state, &self.chat_context)
    }
}

/// Home's own Chat app and direct messages: the list, earlier messages, what is
/// new, what has not arrived, trying again, and a conversation that is not
/// this person's.
#[tokio::test]
async fn the_chat_app_reads_sends_and_tries_direct_messages_again() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    let conversation = fixture.peer.conversation_id.as_str();
    let direct = fixture.peer.service.direct_message_service();
    let local = fixture.peer.store.local_profile_did().to_string();
    let remote = fixture.peer.store.snapshot().unwrap().contacts()[0]
        .remote_presence_device_did()
        .to_string();
    let now = crate::auth::now_ts();
    for index in 0..201 {
        direct
            .persist_outgoing_for_test(
                &local,
                &format!("app-{index:03}"),
                conversation,
                &remote,
                &format!("message {index}"),
                now - 300 + index,
            )
            .unwrap();
    }
    let news = app.news(conversation, true).await;
    let chats = app.rows(&news, "chats").await;
    assert_eq!(chats.len(), 2, "{chats:?}");
    assert_eq!(chats[0]["id"], conversation);
    assert_eq!(chats[0]["name"], "Remote Person");
    let newest = json!({ "text": "message 200", "at": now - 100, "own": true });
    assert_eq!(chats[0]["last"], newest);
    assert_eq!(
        chats[1]["name"], "Chat",
        "the room of all stands below people"
    );
    let rows = app.rows(&news, conversation).await;
    assert_eq!(rows.len(), 201);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["text"], format!("message {index}"));
    }
    assert_eq!(rows[200]["state"], "pending");
    assert_eq!(rows[200]["long"], true);
    assert_eq!(rows[200]["home_delivers"], true);
    let say = |text: &str, request: &str, again: bool| json!({ "conversation": conversation, "text": text, "request": request, "again": again });
    for again in [false, true, true] {
        let sent = app.ask("send", say("see you", "app-mine", again)).await;
        let state = sent["data"]["state"].as_str().unwrap_or_default();
        assert!(["pending", "delivered"].contains(&state), "{sent}");
    }
    let unknown = app.ask("send", say("see you", "app-none", true)).await;
    assert_eq!(unknown["code"], "retry_unavailable", "{unknown}");
    let other_text = app
        .ask("send", say("another text", "app-mine", false))
        .await;
    assert_eq!(other_text["code"], "refused", "{other_text}");
    let news = app.news(conversation, true).await;
    let rows = app.rows(&news, conversation).await;
    assert_eq!(rows.len(), 202);
    assert_eq!(rows[201]["text"], "see you", "one message, however often");
    let chats = app.rows(&news, "chats").await;
    assert_eq!(chats[0]["last"]["text"], "see you");
    assert_eq!(rows[200]["text"], "message 200");
    assert_eq!(rows[0]["text"], "message 0");

    // Blocked: Home holds back what waits, and the app can say so.
    let blocked = fixture.peer.store.snapshot().unwrap().contacts()[0]
        .remote_profile_did()
        .to_string();
    let store = &fixture.peer.store;
    store
        .block_person(&blocked, "Remote Person", None, now)
        .unwrap();
    let news = app.news(conversation, true).await;
    let rows = app.rows(&news, conversation).await;
    assert_eq!(rows[200]["state"], "held");
    assert_eq!(rows[200]["home_delivers"], false);
    store.unblock_person(&blocked).unwrap();

    let stranger = json!({
        "conversation": "direct:not-theirs", "text": "hello", "request": "app-new",
    });
    assert_eq!(app.ask("send", stranger).await["code"], "gone");
    let news = app.news("direct:not-theirs", true).await;
    assert_eq!(news["gone"], json!(["direct:not-theirs"]));
    let rows = app
        .ask("rows", json!({ "list": "direct:not-theirs", "block": 0 }))
        .await;
    assert_eq!(rows["code"], "gone", "{rows}");
}

/// A name finds a conversation. The mark of the list changes with a name, and
/// Community is part of the list.
#[tokio::test]
async fn the_chat_app_finds_a_conversation_by_name() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    let find = |find: &str| json!({ "open": [], "find": find });
    let all = app.ask("news", find("")).await["data"]["chats"].clone();
    let some = app.ask("news", find(" remote ")).await["data"]["chats"].clone();
    let none = app.ask("news", find("zz")).await["data"]["chats"].clone();
    let totals = [&all, &some, &none].map(|chats| chats["total"].as_u64().unwrap());
    assert_eq!(totals, [2, 1, 0]);
    let ask = json!({ "list": "chats", "block": 0, "find": "remote" });
    let block = &app.ask("rows", ask).await["data"]["blocks"][0];
    assert_eq!(block["mark"], some["blocks"][0]);
    assert_eq!(block["rows"][0]["name"], "Remote Person");
}

/// System shows a person their number and gives and takes it. Add in People
/// takes a number for the person's ID. Falsifiers: read no switch in
/// `number_view`; let `change` skip the sign-in, or `owner` for the switch; let
/// `people_contact_look_for` read an ID only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_has_a_number_in_system_and_adds_somebody_by_one() {
    const PATH: &str = "/api/apps/system/number";
    let fixture = direct_api_route_fixture().await;
    let ask = async |token: Option<&str>, method: &str, uri: &str, body: serde_json::Value| {
        let body = match method {
            "GET" => Body::empty(),
            _ => Body::from(body.to_string()),
        };
        let request = direct_api_request(token, method, uri, body);
        let response = fixture.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        let body = body.unwrap();
        let json =
            serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
        (status, json)
    };
    let system = Some(fixture.system_token.as_str());
    let take = json!({ "take": { "digits": 8 } });
    let (_, view) = ask(system, "GET", PATH, json!(null)).await;
    assert_eq!(
        (&view["on"], &view["number"]),
        (&json!(false), &json!(null))
    );
    let (status, refused) = ask(system, "POST", PATH, take.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"], "Elastos Numbers are off on this Home.");

    // The owner turns them on in System. What Home cannot use is not saved.
    assert_eq!(view["switch"], json!({ "now": "off", "connection": false }));
    let switch = |to: &str| json!({ "switch": { "to": to } });
    let other = Some(fixture.wrong_capsule_token.as_str());
    for token in [None, other] {
        let (status, _) = ask(token, "POST", PATH, switch("here")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    // Somebody else of this Home has System too, and neither sees nor turns it.
    let role = crate::auth::RuntimePrincipalRole::Guest;
    let guest = passkey_authority_with_name_role(fixture.dir.path(), Some("Guest"), role);
    let guest = Some(guest.system_token.as_str());
    let (status, seen) = ask(guest, "GET", PATH, json!(null)).await;
    assert_eq!((status, &seen["switch"]), (StatusCode::OK, &json!(null)));
    let (status, _) = ask(guest, "POST", PATH, switch("here")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for (to, why) in [
        (
            "did:key:z6Mk",
            "This is not the ID of a Home. System on the other Home shows it below its number.",
        ),
        ("connection", "The connection in use keeps no numbers."),
    ] {
        let (status, refused) = ask(system, "POST", PATH, switch(to)).await;
        assert_eq!(
            (status, &refused["error"]),
            (StatusCode::CONFLICT, &json!(why))
        );
    }
    let now = || crate::config_file::number_keeper(fixture.dir.path()).unwrap();
    assert_eq!(now(), None);
    let (status, view) = ask(system, "POST", PATH, switch("here")).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        (&view["on"], &view["switch"]["now"]),
        (&json!(true), &json!("here"))
    );
    assert_eq!(now(), Some(crate::config_file::NumberKeeper::ThisHome));
    for token in [None, Some(fixture.wrong_capsule_token.as_str())] {
        for (method, body) in [("GET", json!(null)), ("POST", take.clone())] {
            let (status, _) = ask(token, method, PATH, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method}");
        }
    }
    let (status, view) = ask(system, "POST", PATH, take).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let number = view["number"].as_str().unwrap().to_string();
    assert_eq!(
        (&view["on"], &view["stand_in"]),
        (&json!(true), &json!(true))
    );
    let whose = json!({ "whose": { "number": number.replace('-', " ") } });
    let (_, whose) = ask(system, "POST", PATH, whose).await;
    assert_eq!(
        (&whose["number"], &whose["name"]),
        (&json!(number), &json!("Local Person"))
    );

    // Add in People: the own number leads to the own ID, which People refuses
    // in its own words, and a mistyped one is noticed before anything is sent.
    let people = Some(fixture.wrong_capsule_token.as_str());
    const ADD: &str = "/api/apps/people/contacts/request";
    let own_id = &fixture.profile.document().profile_did;
    let (by_id, words_by_id) = ask(people, "POST", ADD, json!({ "profile_id": own_id })).await;
    let (by_number, words) = ask(people, "POST", ADD, json!({ "profile_id": number })).await;
    assert_eq!((by_number, &words), (by_id, &words_by_id));
    let mistyped = json!({ "profile_id": "1234 5687" });
    let (status, words) = ask(people, "POST", ADD, mistyped).await;
    assert_eq!(
        (status, words),
        (
            StatusCode::CONFLICT,
            json!("This number has a typing mistake.")
        )
    );

    // People looks before it asks, and it knows a number there too.
    const LOOK: &str = "/api/apps/people/contacts/look";
    let (by_id, words_by_id) = ask(people, "POST", LOOK, json!({ "profile_id": own_id })).await;
    let (by_number, words) = ask(people, "POST", LOOK, json!({ "profile_id": number })).await;
    assert_eq!((by_number, &words), (by_id, &words_by_id));
    let mistyped = json!({ "profile_id": "1234 5687" });
    let (status, words) = ask(people, "POST", LOOK, mistyped).await;
    let mistake = json!("This number has a typing mistake.");
    assert_eq!((status, words), (StatusCode::CONFLICT, mistake));

    // A window that still shows another number changes nothing. One that names none
    // is not understood.
    let other = "1234-5678";
    for (change, wanted) in [
        (
            json!({ "give_back": { "number": other } }),
            StatusCode::CONFLICT,
        ),
        (
            json!({ "offer": { "number": other, "to": null } }),
            StatusCode::CONFLICT,
        ),
        (json!({ "give_back": {} }), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({ "offer": { "to": null } }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, refused) = ask(system, "POST", PATH, change).await;
        assert_eq!(status, wanted, "{refused}");
        if wanted == StatusCode::CONFLICT {
            assert_eq!(
                refused["error"],
                "This number has changed since. Look again."
            );
        }
    }
    let give_back = json!({ "give_back": { "number": number } });
    let (_, view) = ask(system, "POST", PATH, give_back).await;
    assert_eq!(
        (&view["number"], &view["resting"], &view["rests"]),
        (&json!(null), &json!([number]), &json!(true))
    );
    let again = json!({ "take_again": { "number": number } });
    let (_, view) = ask(system, "POST", PATH, again).await;
    assert_eq!(view["number"], json!(number));
    let (_, view) = ask(system, "POST", PATH, switch("off")).await;
    assert_eq!(
        (&view["on"], &view["switch"]["now"]),
        (&json!(false), &json!("off"))
    );
    // Off and on again: the number is still theirs.
    let (_, view) = ask(system, "POST", PATH, switch("here")).await;
    assert_eq!(view["number"], json!(number));
}

/// System's Advanced part of Connection, for an owner with one contact.
/// Falsifiers: save a second connection without `consume_passkey_step_up_token`;
/// take a person's name that is not in the asking owner's own list.
#[tokio::test]
async fn system_shows_two_connections_only_to_the_owner_who_switched_them_on() {
    use crate::connection_lines::{self as lines, person_key, sending, Sending, BUILT_IN};
    use elastos_runtime::provider::ProviderCarrierInvoker as _;
    const PATH: &str = "/api/apps/system/connections";
    let fixture = direct_api_route_fixture().await;
    let home = fixture.dir.path();
    let token = fixture.system_token.as_str();
    let ask = async |method: &str, token: &str, body: Option<serde_json::Value>| {
        let body = body.map_or(Body::empty(), |body| Body::from(body.to_string()));
        let request = direct_api_request(Some(token), method, PATH, body);
        let response = fixture.app.clone().oneshot(request).await.unwrap();
        (response.status(), json_response(response).await)
    };
    let connection = async || {
        let path = "/api/apps/system/connection";
        let request = direct_api_request(Some(token), "GET", path, Body::empty());
        json_response(fixture.app.clone().oneshot(request).await.unwrap()).await
    };
    // Switched off: the page hears nothing of it, and nothing can be asked.
    assert!(connection().await.get("several").is_none());
    assert_eq!(ask("GET", token, None).await.0, StatusCode::NOT_FOUND);

    let node = &fixture.peer._local_node;
    let registry = Arc::new(ProviderRegistry::new());
    let first =
        crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(node.endpoint.clone());
    let first: Arc<dyn elastos_runtime::provider::ProviderCarrierInvoker> = Arc::new(first);
    let named = ("module-one".to_string(), first);
    let (key, _) = elastos_identity::load_or_create_did(home).unwrap();
    let open = lines::beside(node, &key, home, Arc::downgrade(&registry), named).unwrap();
    open.run();
    assert_eq!(connection().await["several"], true);
    let other = fixture.wrong_capsule_token.as_str();
    assert_eq!(ask("GET", other, None).await.0, StatusCode::FORBIDDEN);
    let back = json!({"change": "second", "connection": null});
    let refused = ask("POST", other, Some(back.clone())).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);

    let (status, seen) = ask("GET", token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&seen["first"], &seen["second"]),
        (&json!("module-one"), &json!(null))
    );
    assert_eq!(seen["apps"], json!([{"id": "chat-room", "rule": null}]));
    let (alice, contacts) = (
        fixture.peer.store.local_profile_did(),
        fixture.peer.store.snapshot().unwrap(),
    );
    let bob = contacts.contacts()[0].remote_profile_did();
    let id = person_key(alice, bob);
    assert_eq!(
        seen["people"],
        json!([{"id": id, "name": "Remote Person", "rule": null}])
    );
    assert!(!seen.to_string().contains(bob), "an address in the page");

    // A second connection takes the passkey, for exactly this one.
    let mut second = json!({"change": "second", "connection": BUILT_IN});
    let sign = |intent: serde_json::Value| {
        step_up_token_for_app_context(home, "system", token, "system.connections.second", &intent)
    };
    let refused = ask("POST", token, Some(second.clone())).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    second["step_up_token"] = json!(sign(json!({"connection": "another"})));
    let refused = ask("POST", token, Some(second.clone())).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    assert_eq!(open.now().second_in_use, None);
    second["step_up_token"] = json!(sign(json!({"connection": BUILT_IN})));
    let (status, seen) = ask("POST", token, Some(second)).await;
    assert_eq!(status, StatusCode::OK, "{seen}");
    assert_eq!(seen["second_in_use"], BUILT_IN);

    // Which of the two carries messages is the owner's word alone.
    let rule = json!({"connection": BUILT_IN, "only": true});
    let to = |person: &str| json!({"change": "person", "person": person, "rule": rule});
    let (status, seen) = ask("POST", token, Some(to(&id))).await;
    assert_eq!(
        (status, &seen["people"][0]["rule"]),
        (StatusCode::OK, &rule)
    );
    let somebody = person_key(bob, alice);
    let refused = ask("POST", token, Some(to(&somebody))).await;
    assert_eq!(refused.0, StatusCode::CONFLICT);
    let nowhere = json!({"change": "everything", "rule": {"connection": "gone"}});
    let refused = ask("POST", token, Some(nowhere)).await;
    assert_eq!(refused.0, StatusCode::CONFLICT);
    let missing = json!({"change": "everything"});
    let refused = fixture.app.clone().oneshot(direct_api_request(
        Some(token),
        "POST",
        PATH,
        Body::from(missing.to_string()),
    ));
    let refused = refused.await.unwrap();
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // The record names the connection, the app and the person of a message.
    let about = Sending {
        app: "mail".into(),
        from: alice.into(),
        to: bob.into(),
        message_id: "m-1".into(),
    };
    let route = elastos_runtime::provider::ProviderCarrierRoute::PeerDid {
        peer_did: "did:key:nobody".into(),
        timeout_ms: Some(1_000),
        reply_wait_ms: Some(1_000),
    };
    let call = elastos_runtime::provider::ProviderInvocation {
        source: "collaboration-direct".into(),
        target: "collaboration-direct".into(),
        op: "app_deliver".into(),
        request: json!({}),
        transfer: elastos_runtime::provider::ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: elastos_runtime::provider::ProviderInvocationTransport::Local,
    };
    let sent = open.invoke_carrier_provider(&route, &call, json!({}));
    assert!(sending(about, sent).await.is_err());
    let (_, seen) = ask("GET", token, None).await;
    let message = &seen["messages"][0];
    assert_eq!(
        (&message["app"], &message["person"]),
        (&json!("mail"), &json!("Remote Person"))
    );
    assert_eq!(
        seen["apps"][1]["id"], "mail",
        "an app is there after its first message"
    );
    assert!(!seen.to_string().contains(bob));

    let (status, seen) = ask("POST", token, Some(back)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&seen["second"], &seen["people"][0]["rule"]),
        (&json!(null), &json!(null))
    );
    open.finish().await;
}
mod friends;

#[cfg(unix)]
mod chat_app;
