use super::super::home_system::{
    configured_discovery_network_profile_for_test, home_test_get_json, home_test_post_json,
    signed_discovery_message_for_test, TestCollaborationMessageScope,
};
use super::*;
use elastos_runtime::signature::{generate_keypair, SigningKey};

const NETWORK: &str = "gateway-chat-contact-request";
const CONVERSATION: &str = "community";
const CONTACT_REQUEST_PATH: &str = "/api/apps/chat-room/contacts/request";
const PROFILE_ID_PATH: &str = "/api/apps/chat-room/contacts/profile-id";
const PEOPLE_REQUEST_PATH: &str = "/api/apps/people/contacts/request";
const PEOPLE_LOOK_PATH: &str = "/api/apps/people/contacts/look";
const NOT_LISTED: &str = "This person is no longer listed in Community.";

/// A Home with a Profile, a Discovery service and configured Chat, in whose
/// Community a remote person has posted, so Chat lists them. Their signed
/// Discovery advertisement can be made visible. No relay is reachable.
struct ContactRequestHome {
    dir: tempfile::TempDir,
    app: Router,
    authority: TestPasskeyAuthority,
    service: crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    chat: crate::collaboration_product::CollaborationChatProductPort,
    store: crate::collaboration_contact_store::CollaborationContactStore,
    local_profile: crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    remote: RemotePerson,
    chat_context: HomeLaunchTokenContext,
    chat_token: String,
    now: u64,
}

/// A person on another Home. Their Profile authorizes that Home's Chat
/// device and a second device that signs their Discovery advertisement.
struct RemotePerson {
    dir: tempfile::TempDir,
    chat: crate::collaboration_product::CollaborationChatProductPort,
    profile: crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    advertisement: Vec<u8>,
}

impl RemotePerson {
    fn new(display_name: &str, now: u64) -> Self {
        Self::declaring(display_name, now, Vec::new())
    }

    /// A person whose signed Profile also lists `declared` DIDs as its
    /// devices, which any Profile may do without holding their keys.
    fn declaring(display_name: &str, now: u64, declared: Vec<String>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let chat =
            crate::collaboration_product::test_chat_product_port(dir.path(), NETWORK, CONVERSATION);
        let (device_key, _) = generate_keypair();
        let device_key = SigningKey::from_bytes(&device_key.to_bytes());
        let (profile_key, _) = generate_keypair();
        let profile = crate::collaboration_profile_authority::signed_profile_document_for_test(
            &SigningKey::from_bytes(&profile_key.to_bytes()),
            display_name,
            None,
            1,
            None,
            now,
            [
                chat.test_core().test_local_device_did(),
                crate::crypto::encode_signing_key_did(&device_key),
            ]
            .into_iter()
            .chain(declared)
            .collect(),
        )
        .unwrap();
        let advertisement = signed_discovery_message_for_test(
            &device_key,
            &profile.document().profile_did,
            TestCollaborationMessageScope {
                network_id: NETWORK,
                conversation_id:
                    crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID,
            },
            elastos_common::collaboration_protocol::CollaborationRecipient {
                kind:
                    elastos_common::collaboration_protocol::CollaborationRecipientKind::Conversation,
                id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID
                    .to_string(),
            },
            crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
            serde_json::to_value(
                crate::collaboration_discovery::CollaborationDiscoveryAdvertisementPayload {
                    signed_profile: profile.signed_envelope().clone(),
                },
            )
            .unwrap(),
            now..now
                + crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
        );
        Self {
            dir,
            chat,
            profile,
            advertisement,
        }
    }

    fn did(&self) -> &str {
        &self.profile.document().profile_did
    }

    fn participant_ref(&self) -> String {
        home_people_contact_id(self.did())
    }
}

/// A Community node from before requests by DID: it answers the Discovery
/// mailbox and refuses the rest. It counts what this Home asks it.
#[derive(Default)]
struct OlderCommunityNode(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl elastos_runtime::provider::ProviderCarrierInvoker for OlderCommunityNode {
    async fn remember_peer_ticket(
        &self,
        _peer_did: &str,
        _ticket: &str,
    ) -> Result<(), elastos_runtime::provider::ProviderError> {
        Ok(())
    }

    async fn invoke_carrier_provider(
        &self,
        _route: &elastos_runtime::provider::ProviderCarrierRoute,
        invocation: &elastos_runtime::provider::ProviderInvocation,
        _request: serde_json::Value,
    ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if invocation.op == "poll_requests" {
            return Ok(serde_json::json!({
                "status": "ok",
                "data": { "requests": [], "decisions": [] }
            }));
        }
        Err(elastos_runtime::provider::ProviderError::Provider(
            "unsupported operation".to_string(),
        ))
    }
}

impl ContactRequestHome {
    async fn new() -> Self {
        let (trusted_key, _) = generate_keypair();
        Self::on(
            configured_discovery_network_profile_for_test(&trusted_key, NETWORK),
            elastos_runtime::provider::ProviderRegistry::new(),
        )
        .await
    }

    /// A Home that has just started, behind an `OlderCommunityNode`.
    #[cfg(unix)]
    async fn behind_an_older_node() -> (Self, Arc<OlderCommunityNode>) {
        let node = Arc::new(OlderCommunityNode::default());
        let registry = elastos_runtime::provider::ProviderRegistry::new();
        registry.set_carrier_invoker(node.clone()).await;
        let (node_key, _) = generate_keypair();
        let id = iroh::SecretKey::from_bytes(&node_key.to_bytes()).public();
        let ticket =
            serde_json::json!({ "endpoints": [iroh::EndpointAddr::from(id)], "topic": null });
        let peer = crate::collaboration_network::CollaborationBootstrapPeer {
            node_id: id.to_string(),
            connect_ticket: data_encoding::BASE32_NOPAD
                .encode(ticket.to_string().as_bytes())
                .to_ascii_lowercase(),
        };
        let (trusted_key, _) = generate_keypair();
        let network = crate::collaboration_discovery_runtime::tests::signed_profile(
            NETWORK,
            &SigningKey::from_bytes(&trusted_key.to_bytes()),
            vec![peer],
        );
        (Self::on(network, registry).await, node)
    }

    async fn on(
        network_profile: crate::collaboration_network::VerifiedCollaborationNetworkProfile,
        registry: elastos_runtime::provider::ProviderRegistry,
    ) -> Self {
        let now = crate::auth::now_ts();
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let authority = passkey_authority_with_name(dir.path(), Some("Local"));
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);

        // Production keys Discovery with the runtime device identity, which is
        // the device the local Profile authorizes.
        let (runtime_device_key, _) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let service = crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&runtime_device_key.to_bytes()),
            network_profile.clone(),
            Arc::new(registry),
        )
        .await
        .unwrap();
        let chat =
            crate::collaboration_product::test_chat_product_port(dir.path(), NETWORK, CONVERSATION);
        let app = contact_request_router(dir.path(), &service, &chat);

        let (status, _) = home_test_post_json(
            &app,
            "/api/apps/people/profile",
            &authority.people_token,
            "null",
            serde_json::json!({ "display_name": "Local Profile" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
        let local_profile = crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            &authority.principal_id,
            &localhost_root,
        )
        .unwrap()
        .unwrap();
        let local_device_did =
            crate::collaboration_profile_authority::load_existing_device_did(dir.path())
                .unwrap()
                .unwrap();
        let store = crate::collaboration_contact_store::CollaborationContactStore::new(
            dir.path(),
            &authority.principal_id,
            &localhost_root,
            network_profile,
            &local_profile,
            &local_device_did,
        )
        .unwrap();

        let remote = RemotePerson::new("Remote", now);
        let chat_context = HomeLaunchTokenContext::for_test(
            authority.principal_id.clone(),
            authority.session_id.clone(),
            Some(authority.proof_binding_id.clone()),
            authority.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        );
        let chat_token = issue_home_projection_launch_token_with_context(
            dir.path(),
            CHAT_ROOM_CAPSULE_ID,
            CHAT_ROOM_CAPSULE_ID,
            &chat_context,
        )
        .unwrap();
        let home = Self {
            dir,
            app,
            authority,
            service,
            chat,
            store,
            local_profile,
            remote,
            chat_context,
            chat_token,
            now,
        };
        home.post_in_community(&home.remote);
        home
    }

    /// `remote` posts in this Home's Community: their Home signs a message
    /// that this Home ingests and projects, so Chat lists them as verified.
    fn post_in_community(&self, remote: &RemotePerson) {
        let body = format!("hello from {}", remote.profile.document().display_name);
        let prepared = remote
            .chat
            .prepare_message(
                crate::collaboration_product::chat_message_request_binding(
                    "chat-message:contact-request-test",
                    "remote-principal",
                    &body,
                    &remote.profile,
                )
                .unwrap(),
                &body,
                &remote.profile,
                self.now,
            )
            .unwrap();
        remote
            .chat
            .project_prepared_message(remote.dir.path(), &prepared, None)
            .unwrap();
        let outgoing = remote.chat.test_core().pending_outgoing(self.now).unwrap();
        let frame = remote
            .chat
            .test_core()
            .prepare_transport_frame(outgoing[0].envelope_bytes())
            .unwrap();
        self.chat
            .test_core()
            .ingest_transport_frame(&frame, self.now)
            .unwrap();
        for handoff in self.chat.pending_messages().unwrap() {
            self.chat
                .project_handoff(self.dir.path(), &handoff)
                .unwrap();
        }
    }

    fn show(&self, visible: Vec<Vec<u8>>) {
        self.service
            .seed_visible_discovery_for_test(&self.store, &self.local_profile, visible, self.now)
            .unwrap();
    }

    async fn request(&self, token: Option<&str>, participant_ref: &str) -> (StatusCode, String) {
        self.post(
            CONTACT_REQUEST_PATH,
            token,
            serde_json::json!({ "participant_ref": participant_ref }),
        )
        .await
    }

    async fn post(
        &self,
        path: &str,
        token: Option<&str>,
        payload: serde_json::Value,
    ) -> (StatusCode, String) {
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .header(HOST, "localhost:61180")
            .header("origin", "null")
            .header(CONTENT_TYPE, "application/json");
        if let Some(token) = token {
            request = request.header("x-elastos-home-token", token);
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(payload.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn outgoing_requests(
        &self,
    ) -> Vec<crate::collaboration_contact_store::CollaborationOutgoingContactRequest> {
        self.store.outgoing_pending_requests(self.now).unwrap()
    }

    fn incoming_request(&self) -> String {
        let advertisement = self
            .store
            .published_local_advertisement(self.now)
            .unwrap()
            .unwrap();
        let (key, _) = generate_keypair();
        let key = SigningKey::from_bytes(&key.to_bytes());
        let profile = crate::collaboration_profile_authority::signed_profile_document_for_test(
            &key,
            "Requester",
            None,
            1,
            None,
            self.now,
            vec![crate::crypto::encode_signing_key_did(&key)],
        )
        .unwrap();
        let request = signed_discovery_message_for_test(
            &key,
            &profile.document().profile_did,
            TestCollaborationMessageScope {
                network_id: NETWORK,
                conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_ID,
            },
            elastos_common::collaboration_protocol::CollaborationRecipient {
                kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Profile,
                id: self.local_profile.document().profile_did.clone(),
            },
            crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
            serde_json::to_value(crate::collaboration_discovery::CollaborationContactRequestPayload {
                advertisement_envelope_sha256:
                    elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                        &advertisement,
                    ),
                signed_profile: profile.signed_envelope().clone(),
            })
            .unwrap(),
            self.now..self.now
                + crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS,
        );
        self.store
            .record_incoming_contact_request(&request, self.now)
            .unwrap();
        elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(&request)
    }

    fn contact_bytes(&self) -> Vec<u8> {
        let uri = format!(
            "{}/.AppData/ElastOS/People/contact-state.json",
            self.store.localhost_root()
        );
        let path =
            elastos_common::localhost::rooted_localhost_fs_path(self.dir.path(), &uri).unwrap();
        std::fs::read(path).unwrap()
    }
}

fn contact_request_router(
    data_dir: &std::path::Path,
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    chat: &crate::collaboration_product::CollaborationChatProductPort,
) -> Router {
    gateway_router(contact_request_state(data_dir, service, chat))
}

fn contact_request_state(
    data_dir: &std::path::Path,
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    chat: &crate::collaboration_product::CollaborationChatProductPort,
) -> GatewayState {
    let mut state = test_state(data_dir);
    state.collaboration_discovery_service = Some(service.clone());
    state.collaboration_chat_product_port = Some(chat.clone());
    state
}

/// The People app asks Home, and gets what the People page got: the same
/// contacts, the same changes and the same refusals.
#[cfg(unix)]
#[tokio::test]
async fn the_people_app_gets_from_home_what_the_people_page_got() {
    use crate::api::people_app::{answer, PeopleCall};
    use std::time::{Duration, Instant};

    let home = &ContactRequestHome::new().await;
    home.show(vec![home.remote.advertisement.clone()]);
    let state = contact_request_state(home.dir.path(), &home.service, &home.chat);
    let state = &state;
    // The person as Home knows them when they open an app.
    let context = &require_carried_home_launch_token(
        home.dir.path(),
        &home.authority.people_token,
        &["people"],
    )
    .unwrap()
    .context;
    let ask_at = |since: Instant, looks: bool, op: &'static str, params: serde_json::Value| async move {
        let call = PeopleCall::read(op, params).expect("a call on the list");
        let answered = answer(state, context, &call, since, || false, || looks).await;
        assert!(!answered.to_string().contains(" DID"), "{answered}");
        answered
    };
    let ask = |op, params| ask_at(Instant::now(), true, op, params);
    let none = || serde_json::json!({});

    let first = ask("summary", none()).await;
    let data = &first["data"];
    assert_eq!(data["profile"]["state"], "ready", "{first}");
    assert_eq!(data["profile"]["name"], "Local Profile");
    assert_eq!(
        data["id"],
        home.local_profile.document().profile_did.as_str()
    );
    assert_eq!(data["contacts"]["all"], 0);
    assert!(!first.to_string().contains(home.remote.did()));
    let visible = data["public"]["rows"][0]["id"].clone();
    assert_eq!(data["public"]["rows"][0]["name"], "Remote", "{first}");
    assert_eq!(data["public"]["rows"][0]["status"], "visible");

    // Nothing is new. An app that shows this picture is told so after the wait,
    // and one that nobody looks at is told so whatever happened.
    let seen = serde_json::json!({ "seen": data["seen"] });
    let late = Instant::now() - Duration::from_secs(24);
    let same = serde_json::json!({ "status": "ok", "data": seen });
    assert_eq!(ask_at(late, true, "summary", seen.clone()).await, same);

    let asked = ask("request", serde_json::json!({ "visible": visible })).await;
    assert_eq!(asked["data"]["message"], "Request sent.", "{asked}");
    assert_eq!(home.outgoing_requests().len(), 1);
    assert_eq!(ask_at(late, false, "summary", seen.clone()).await, same);
    let news = ask("summary", seen).await;
    assert_eq!(
        news["data"]["contacts"]["rows"][0]["relationship"],
        "requested"
    );
    assert_eq!(news["data"]["public"]["rows"][0]["status"], "requested");

    let add = |id: &str| ask("add", serde_json::json!({ "id": id }));
    let own = add(&home.local_profile.document().profile_did).await;
    assert_eq!(own["data"]["message"], "That's your own ID.");
    let odd = add("somebody").await;
    let told = "That isn't a person's ID. Ask them to copy it in People.";
    assert_eq!(
        (&odd["status"], &odd["message"]),
        (&"error".into(), &told.into())
    );
    let device = add(&home.remote.chat.test_core().test_local_device_did()).await;
    assert_eq!(
        device["message"],
        "That's the ID of their device. Use the ID shown in their People."
    );
    assert_eq!(home.outgoing_requests().len(), 1);
    let unknown = RemotePerson::new("Unknown", home.now);
    // Who it is comes first, in Home's words, and sends nothing.
    let look = |id: &str| ask("look", serde_json::json!({ "id": id }));
    let who = look(unknown.did()).await;
    let told = format!(
        "Your Home does not know this person yet. Their ID ends in {}. If that is right, send the request.",
        &unknown.did()[unknown.did().len() - 6..]
    );
    assert_eq!(
        who["data"],
        serde_json::json!({ "message": told, "new": true }),
        "{who}"
    );
    let known = look(home.remote.did()).await;
    assert_eq!(
        known["data"],
        serde_json::json!({ "message": "You already sent Remote a request.", "new": false }),
        "{known}"
    );
    assert_eq!(look("somebody").await["message"], odd["message"]);
    assert_eq!(home.outgoing_requests().len(), 1);
    assert_eq!(add(unknown.did()).await["status"], "ok");
    assert_eq!(home.outgoing_requests().len(), 2);

    // A name finds contacts, and a request without a name stays in the list.
    let find = |find: &str| ask("summary", serde_json::json!({ "find": find }));
    let (all, some, nobody) = (find("").await, find(" REM ").await, find("zz").await);
    let counts = |it: &serde_json::Value| {
        let contacts = &it["data"]["contacts"];
        (contacts["all"].as_u64(), contacts["found"].as_u64())
    };
    assert_eq!(counts(&all), (Some(2), Some(2)), "{all}");
    // A request is not a contact yet, and one without a name stands last.
    assert_eq!(all["data"]["contacts"]["connected"], 0, "{all}");
    assert_eq!(all["data"]["contacts"]["rows"][0]["name"], "Remote");
    assert_eq!(counts(&some), (Some(2), Some(1)), "{some}");
    assert_eq!(counts(&nobody), (Some(2), Some(0)), "{nobody}");
    assert_eq!(some["data"]["find"], "REM");

    let gone = ask("remove", serde_json::json!({ "contact": "contact:none" })).await;
    assert_eq!(
        gone["message"], "Could not complete that. Try again.",
        "{gone}"
    );
    // Home shows the person's name in other places too, so its page hears of it.
    let events = |cursor: String| async move {
        let path = format!("/api/apps/home/events?wait_ms=0&cursor={cursor}");
        let token = &home.authority.home_token;
        let origin = "http://localhost:61180";
        let (status, events) = home_test_get_json(&home.app, &path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{events}");
        let kinds = events["events"].as_array().unwrap().iter();
        let people = kinds
            .filter(|event| event["kind"] == "people.changed")
            .count();
        (events["cursor"].as_str().unwrap().to_string(), people)
    };
    let (before, _) = events(String::new()).await;
    assert_eq!(events(before.clone()).await, (before.clone(), 0));
    let named = ask("profile", serde_json::json!({ "name": " New Name " })).await;
    assert_eq!(named["data"]["message"], "Profile saved.", "{named}");
    assert_eq!(events(before).await.1, 1);
    assert_eq!(find("").await["data"]["profile"]["name"], "New Name");
    for name in [" ", &"x".repeat(65), "a/b", "ElastOS user"] {
        let not_taken = ask("profile", serde_json::json!({ "name": name })).await;
        assert_eq!(not_taken["status"], "error", "{not_taken}");
        let told = not_taken["message"].as_str().unwrap();
        assert!(told.starts_with("Choose another name"), "{name}: {told}");
    }
    assert_eq!(find("").await["data"]["profile"]["name"], "New Name");
}

/// The list of calls is closed: no other operation, no field that names a
/// person or an app, and not Home's own question about the app.
#[cfg(unix)]
#[test]
fn the_people_app_cannot_say_more_than_the_list() {
    use crate::api::people_app::PeopleCall;
    let read = |op: &str, params: &str| PeopleCall::read(op, json(params)).is_some();
    assert!(read("summary", "{}") && read("refresh", "{}"));
    // An app that names no picture gets the one of now.
    assert!(read("summary", r#"{"seen":null,"find":""}"#));
    assert!(read("remove", r#"{"contact":"contact:a"}"#));
    assert!(read("look", r#"{"id":"did:key:z6MkBo"}"#));
    for (op, params) in [
        ("opened", "{}"),
        ("delete_all", "{}"),
        ("remove", "{}"),
        (
            "look",
            r#"{"id":"did:key:z6MkBo","principal_id":"person:b"}"#,
        ),
        (
            "remove",
            r#"{"contact":"contact:a","principal_id":"person:b"}"#,
        ),
        ("summary", r#"{"launch":"other"}"#),
        ("public", r#"{"enabled":"yes"}"#),
    ] {
        assert!(!read(op, params), "{op} {params}");
    }
}

fn json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn test_chat_contact_request_refuses_callers_without_a_chat_session() {
    let home = ContactRequestHome::new().await;
    home.show(vec![home.remote.advertisement.clone()]);
    let participant_ref = home.remote.participant_ref();

    let (status, body) = home.request(None, &participant_ref).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let expired = issue_expired_home_projection_token_with_context(
        home.dir.path(),
        CHAT_ROOM_CAPSULE_ID,
        &home.chat_context,
    )
    .unwrap();
    let (status, body) = home.request(Some(&expired), &participant_ref).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // A valid launch token for another app passes the front door, then Chat
    // refuses it.
    let (status, body) = home
        .request(Some(&home.authority.people_token), &participant_ref)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    assert!(home.outgoing_requests().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn test_chat_contact_request_queues_a_request_by_did_with_discovery_off() {
    let home = ContactRequestHome::new().await;
    assert!(!home.store.discovery_enabled().unwrap());

    // Someone Chat does not list cannot be asked through a card.
    let stranger = RemotePerson::new("Stranger", home.now);
    let (status, body) = home
        .request(Some(&home.chat_token), &stranger.participant_ref())
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, NOT_LISTED);
    assert!(home.outgoing_requests().is_empty());

    // A person who posted in Community is asked by their DID and named as
    // Chat names them, from the signed Profile on their posts.
    let participant_ref = home.remote.participant_ref();
    let (status, body) = home.request(Some(&home.chat_token), &participant_ref).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body),
        serde_json::json!({
            "status": "requested",
            "message": "Request sent.",
        })
    );
    assert!(!body.contains("did:key:"), "{body}");
    let outgoing = home.outgoing_requests();
    assert_eq!(outgoing.len(), 1);
    assert!(outgoing[0].addressed_by_did);
    assert_eq!(outgoing[0].recipient_profile_did, home.remote.did());

    // Asking again reuses the waiting request.
    let (status, body) = home.request(Some(&home.chat_token), &participant_ref).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body),
        serde_json::json!({
            "status": "already_requested",
            "message": "Request sent.",
        })
    );
    assert_eq!(home.outgoing_requests().len(), 1);
    assert!(!home.store.discovery_enabled().unwrap());
}

#[cfg(unix)]
#[tokio::test]
async fn test_chat_contact_request_binds_to_the_listing_of_a_person_visible_in_discovery() {
    let home = ContactRequestHome::new().await;
    home.show(vec![home.remote.advertisement.clone()]);
    home.service.set_profile_relay_unsupported_for_test();
    let participant_ref = home.remote.participant_ref();

    // The v1 request, which a Community node older than 0.8.0 still carries.
    let (status, body) = home.request(Some(&home.chat_token), &participant_ref).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body),
        serde_json::json!({
            "status": "requested",
            "message": "Request sent.",
        })
    );
    let outgoing = home.outgoing_requests();
    assert_eq!(outgoing.len(), 1);
    assert!(!outgoing[0].addressed_by_did);

    // Asking again reuses the stored request.
    let (status, body) = home.request(Some(&home.chat_token), &participant_ref).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["status"], "already_requested");
    assert_eq!(home.outgoing_requests().len(), 1);
}

/// Whoever makes a Profile in People shows their invite at once. Home looks for
/// the answers to it, and takes up a new name, without another app being opened.
#[cfg(unix)]
#[tokio::test]
async fn a_profile_made_or_renamed_in_people_is_known_to_the_worker_at_once() {
    let home = ContactRequestHome::new().await;
    let known = || {
        let known = home.service.registered_context_snapshot_for_test();
        let known = known["sync"].as_array().unwrap().clone();
        known
            .iter()
            .map(|one| one["profile_revision"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    let first = known();
    assert_eq!(first.len(), 1, "nobody looks for requests to this Profile");
    let (status, body) = home
        .post(
            "/api/apps/people/profile",
            Some(&home.authority.people_token),
            serde_json::json!({ "display_name": "Another Name" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(known(), [first[0] + 1]);
}

/// A listing lasts ten minutes and is replaced before that. A request to a
/// person chosen from Public goes to their DID and outlives it, from People
/// and from their Chat card alike.
#[cfg(unix)]
#[tokio::test]
async fn a_person_chosen_from_public_is_asked_by_did() {
    for from_people in [true, false] {
        let home = ContactRequestHome::new().await;
        // Chat lists people of this Community; Public also lists others.
        let elsewhere = RemotePerson::new("From Public", home.now);
        let person = if from_people {
            &elsewhere
        } else {
            &home.remote
        };
        home.show(vec![person.advertisement.clone()]);
        let (status, body) = if from_people {
            let advertisement_id =
                elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                    &person.advertisement,
                );
            home.post(
                "/api/apps/people/discovery/requests",
                Some(&home.authority.people_token),
                serde_json::json!({ "advertisement_id": advertisement_id }),
            )
            .await
        } else {
            home.request(Some(&home.chat_token), &person.participant_ref())
                .await
        };
        assert_eq!(status, StatusCode::OK, "{body}");
        let outgoing = home.outgoing_requests();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].recipient_profile_did, person.did());
        assert!(outgoing[0].addressed_by_did);
        assert_eq!(
            outgoing[0].expires_at - outgoing[0].created_at,
            crate::collaboration_discovery::COLLABORATION_PROFILE_CONTACT_REQUEST_TTL_SECS
        );

        let (status, people) = home_test_get_json(
            &home.app,
            "/api/apps/people/summary",
            &home.authority.people_token,
            "null",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{people}");
        let row = &people["people"]["contacts"][0];
        assert_eq!(row["relationship"], "requested", "{people}");
        assert_eq!(
            row["display_name"],
            person.profile.document().display_name,
            "{people}"
        );
        assert_eq!(
            people["discovery"]["discovered_peers"][0]["status"],
            "requested"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_chat_profile_id_is_released_only_for_a_listed_person() {
    let home = ContactRequestHome::new().await;
    let participant_ref = home.remote.participant_ref();
    let body = serde_json::json!({ "participant_ref": participant_ref });

    let (status, _) = home.post(PROFILE_ID_PATH, None, body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, response) = home
        .post(
            PROFILE_ID_PATH,
            Some(&home.authority.people_token),
            body.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{response}");
    assert!(!response.contains("did:key:"), "{response}");

    let stranger = RemotePerson::new("Stranger", home.now);
    let (status, response) = home
        .post(
            PROFILE_ID_PATH,
            Some(&home.chat_token),
            serde_json::json!({ "participant_ref": stranger.participant_ref() }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response, NOT_LISTED);

    let (status, response) = home
        .post(PROFILE_ID_PATH, Some(&home.chat_token), body)
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(
        json(&response),
        serde_json::json!({ "profile_id": home.remote.did() })
    );
    // Copying a DID asks nobody anything.
    assert!(home.outgoing_requests().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_contact_request_by_did_answers_each_status_without_echoing_the_did() {
    let home = ContactRequestHome::new().await;
    let token = home.authority.people_token.clone();
    let ask = |token: Option<String>, profile_id: String| {
        let home = &home;
        async move {
            home.post(
                PEOPLE_REQUEST_PATH,
                token.as_deref(),
                serde_json::json!({ "profile_id": profile_id }),
            )
            .await
        }
    };
    let remote_did = home.remote.did().to_string();

    // Only People's own launch token may ask.
    for other in [None, Some(home.chat_token.clone())] {
        let (status, body) = ask(other, remote_did.clone()).await;
        assert!(status.is_client_error(), "{status} {body}");
        assert!(!body.contains("did:key:"), "{body}");
    }
    assert!(home.outgoing_requests().is_empty());

    // Not a DID, or this Home's device DID: refused without an echo.
    let device_did =
        crate::collaboration_profile_authority::load_existing_device_did(home.dir.path())
            .unwrap()
            .unwrap();
    for (profile_id, expected) in [
        (
            "did:key:not-a-key".to_string(),
            "That isn't a person's ID. Ask them to copy it in People.",
        ),
        (
            device_did,
            "That's the ID of this device. Use the ID shown in People.",
        ),
    ] {
        let (status, body) = ask(Some(token.clone()), profile_id).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body, expected);
    }

    // Your own DID is answered, not sent.
    let own = home.local_profile.document().profile_did.clone();
    let (status, body) = ask(Some(token.clone()), own).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body),
        serde_json::json!({ "status": "own_profile", "message": "That's your own ID." })
    );
    assert!(home.outgoing_requests().is_empty());

    // Anyone else's DID is queued once, whatever Discovery says, named from
    // their signed Community posts when this Home holds them.
    let (status, body) = ask(Some(token.clone()), format!("  {remote_did}  ")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body),
        serde_json::json!({
            "status": "requested",
            "message": "Request sent.",
        })
    );
    assert!(!body.contains("did:key:"), "{body}");
    let (status, body) = ask(Some(token.clone()), remote_did.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["status"], "already_requested");
    assert_eq!(home.outgoing_requests().len(), 1);
    // Someone who never posted and isn't a contact has no signed name here.
    let unknown = RemotePerson::new("Unknown", home.now);
    let (status, body) = ask(Some(token.clone()), unknown.did().to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body),
        serde_json::json!({
            "status": "requested",
            "message": "Request sent.",
        })
    );
    assert_eq!(home.outgoing_requests().len(), 2);

    // People shows the waiting rows with the same names, an unknown one with
    // none, and says when the Community node cannot deliver requests by DID.
    let requested_rows = || async {
        let (status, summary) =
            home_test_get_json(&home.app, "/api/apps/people/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        assert_eq!(
            summary["profile_id"],
            home.local_profile.document().profile_did.as_str()
        );
        assert!(!summary.to_string().contains(home.remote.did()));
        let mut rows = summary["people"]["contacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["relationship"] == "requested")
            .cloned()
            .collect::<Vec<_>>();
        rows.sort_by_key(|row| row["display_name"].as_str().unwrap().to_string());
        rows
    };
    let rows = requested_rows().await;
    let names = rows
        .iter()
        .map(|row| row["display_name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["", "Remote"]);
    assert!(rows.iter().all(|row| row.get("delivery_detail").is_none()));
    home.service.set_profile_relay_unsupported_for_test();
    for row in requested_rows().await {
        assert_eq!(
            row["delivery_detail"],
            crate::collaboration_discovery_runtime::PROFILE_CONTACT_UNDELIVERABLE_DETAIL
        );
    }
    // A new request is refused while that lasts.
    let stranger = RemotePerson::new("Stranger", home.now);
    let (status, body) = ask(Some(token.clone()), stranger.did().to_string()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body,
        "They may be on an older version. Ask them to update, or turn on Public in People on both Homes."
    );
    assert_eq!(home.outgoing_requests().len(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_says_who_an_id_belongs_to_before_anything_is_sent() {
    let home = ContactRequestHome::new().await;
    let token = home.authority.people_token.clone();
    let post = |path: &'static str, token: Option<String>, profile_id: String| {
        let home = &home;
        async move {
            let body = serde_json::json!({ "profile_id": profile_id });
            home.post(path, token.as_deref(), body).await
        }
    };
    let look = |profile_id: &str| post(PEOPLE_LOOK_PATH, Some(token.clone()), profile_id.into());
    let end = |did: &str| did[did.len() - 6..].to_string();
    // Every file that People keeps for this person.
    let kept = || {
        let uri = format!("{}/.AppData/ElastOS/People", home.store.localhost_root());
        let folder =
            elastos_common::localhost::rooted_localhost_fs_path(home.dir.path(), &uri).unwrap();
        let files = std::fs::read_dir(folder).map(|files| {
            let paths = files.map(|file| file.unwrap().path());
            paths
                .map(|path| (path.clone(), std::fs::read(path).unwrap()))
                .collect::<std::collections::BTreeMap<_, _>>()
        });
        files.unwrap_or_default()
    };
    let before = kept();

    // Only People may ask.
    for other in [None, Some(home.chat_token.clone())] {
        let (status, body) = post(PEOPLE_LOOK_PATH, other, home.remote.did().into()).await;
        assert!(status.is_client_error(), "{status} {body}");
    }

    // Somebody whose signed name this Home holds, and somebody it never met.
    let known = home.remote.did().to_string();
    let stranger = RemotePerson::new("Stranger", home.now);
    for (did, who) in [
        (known.as_str(), "This is Remote."),
        (stranger.did(), "Your Home does not know this person yet."),
    ] {
        let (status, body) = look(&format!(" {did} ")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains("did:key:"), "{body}");
        let message = format!(
            "{who} Their ID ends in {}. If that is right, send the request.",
            end(did)
        );
        assert_eq!(
            json(&body),
            serde_json::json!({ "status": "new", "message": message })
        );
    }
    let own = home.local_profile.document().profile_did.clone();
    let (status, body) = look(&own).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body),
        serde_json::json!({ "status": "own_profile", "message": "That's your own ID." })
    );

    // What is no person's ID meets the words of a request, one for one.
    let own_device =
        crate::collaboration_profile_authority::load_existing_device_did(home.dir.path())
            .unwrap()
            .unwrap();
    let their_device = home.remote.chat.test_core().test_local_device_did();
    let mut answers = std::collections::BTreeSet::new();
    for refused in [
        "",
        "https://example.com/menu",
        "did:key:z6Mk",
        &format!("{known}/path"),
        &format!("{known}{known}"),
        &own_device,
        &their_device,
    ] {
        let looked = look(refused).await;
        assert_eq!(looked.0, StatusCode::BAD_REQUEST, "{refused}: {}", looked.1);
        let asked = post(PEOPLE_REQUEST_PATH, Some(token.clone()), refused.into()).await;
        assert_eq!(looked, asked, "{refused}");
        answers.insert(looked.1);
    }
    assert_eq!(answers.len(), 3, "{answers:?}");

    // Looking wrote nothing down. The request is a step of its own.
    assert!(home.outgoing_requests().is_empty());
    assert_eq!(kept(), before);
    for did in [known.as_str(), stranger.did()] {
        let (status, body) = post(PEOPLE_REQUEST_PATH, Some(token.clone()), did.into()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(home.outgoing_requests().len(), 2);
    assert_ne!(kept(), before);
    for (did, whom) in [(known.as_str(), "Remote"), (stranger.did(), "them")] {
        let (status, body) = look(did).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let message = format!("You already sent {whom} a request.");
        assert_eq!(
            json(&body),
            serde_json::json!({ "status": "already_requested", "message": message })
        );
    }

    // A request that could not go out is refused here already.
    home.service.set_profile_relay_unsupported_for_test();
    let (status, body) = look(RemotePerson::new("Late", home.now).did()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body,
        crate::collaboration_discovery_runtime::PROFILE_CONTACT_UNDELIVERABLE_DETAIL
    );
}

/// The first look since this Home started already knows whether its Community
/// node can deliver a request, and answers as sending would.
#[cfg(unix)]
#[tokio::test]
async fn test_people_invites_no_request_that_the_community_node_cannot_deliver() {
    let (home, node) = ContactRequestHome::behind_an_older_node().await;
    let token = home.authority.people_token.clone();
    let post = |path: &'static str, did: &str| {
        let body = serde_json::json!({ "profile_id": did });
        let (home, token) = (&home, token.clone());
        async move { home.post(path, Some(&token), body).await }
    };
    let asked = || node.0.load(std::sync::atomic::Ordering::SeqCst);

    // What needs no request is answered by this Home alone.
    let own = home.local_profile.document().profile_did.clone();
    for (did, expected) in [
        (own.as_str(), StatusCode::OK),
        ("did:key:z6Mk", StatusCode::BAD_REQUEST),
    ] {
        let (status, body) = post(PEOPLE_LOOK_PATH, did).await;
        assert_eq!(status, expected, "{body}");
    }
    assert_eq!(asked(), 0);

    assert!(!home.service.profile_contact_delivery_unavailable());
    let looked = post(PEOPLE_LOOK_PATH, home.remote.did()).await;
    assert_eq!(
        looked,
        (
            StatusCode::CONFLICT,
            crate::collaboration_discovery_runtime::PROFILE_CONTACT_UNDELIVERABLE_DETAIL
                .to_string()
        )
    );
    assert_eq!(
        looked,
        post(PEOPLE_REQUEST_PATH, home.remote.did()).await,
        "looking and sending give one answer"
    );
    assert!(asked() > 0);
    assert!(home.outgoing_requests().is_empty());
}

/// With every place for waiting requests taken, looking and sending still give
/// one answer: that the Community node cannot deliver a request comes before
/// the advice to wait for answers, also on the first look since Home started.
#[cfg(unix)]
#[tokio::test]
async fn test_people_says_what_sending_says_while_all_requests_wait() {
    use crate::collaboration_discovery_runtime as discovery;
    let full = "You have 16 requests waiting. Wait for answers before sending more.";
    let (older, node) = ContactRequestHome::behind_an_older_node().await;
    for (home, expected) in [
        (older, discovery::PROFILE_CONTACT_UNDELIVERABLE_DETAIL),
        // This node cannot be reached, so nothing is known of it.
        (ContactRequestHome::new().await, full),
    ] {
        // Asked earlier: this Home has not heard from its node since it started.
        let mut waiting = Vec::new();
        for _ in 0..crate::collaboration_contact_store::MAX_WAITING_OUTGOING_PROFILE_REQUESTS {
            let did = crate::crypto::encode_signing_key_did(&generate_keypair().0);
            let sent = home
                .service
                .send_profile_contact_request(&home.store, &did, &[], &home.local_profile, home.now)
                .await
                .unwrap();
            assert_eq!(sent, discovery::ProfileContactRequestOutcome::Requested);
            waiting.push(did);
        }
        assert!(!home.service.profile_contact_delivery_unavailable());
        let post = |path: &'static str, did: &str| {
            let body = serde_json::json!({ "profile_id": did });
            let home = &home;
            async move {
                home.post(path, Some(&home.authority.people_token), body)
                    .await
            }
        };

        // Somebody who was asked already is known without the node.
        let asked = || node.0.load(std::sync::atomic::Ordering::SeqCst);
        let before = asked();
        let (status, body) = post(PEOPLE_LOOK_PATH, &waiting[0]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body)["status"], "already_requested");
        assert_eq!(asked(), before);

        let looked = post(PEOPLE_LOOK_PATH, home.remote.did()).await;
        assert_eq!(looked, (StatusCode::CONFLICT, expected.to_string()));
        let sent = post(PEOPLE_REQUEST_PATH, home.remote.did()).await;
        assert_eq!(looked, sent, "looking and sending give one answer");
        assert_eq!(home.outgoing_requests().len(), waiting.len());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_refuses_the_device_did_of_someone_who_posted_in_community() {
    // Not a contact and no presence: only their signed Community post names
    // the device their Home signs with, which System > About shows them.
    let home = ContactRequestHome::new().await;
    let device = home.remote.chat.test_core().test_local_device_did();
    assert!(home.remote.profile.authorizes_endpoint(&device));
    let (status, body) = home
        .post(
            PEOPLE_REQUEST_PATH,
            Some(&home.authority.people_token),
            serde_json::json!({ "profile_id": device }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        "That's the ID of their device. Use the ID shown in their People."
    );
    assert!(home.outgoing_requests().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn test_a_did_another_profile_only_declares_is_still_asked() {
    // A member lists the victim's Profile DID among their own devices and
    // posts once. The declaration proves nothing about the victim's key, so
    // asking the victim by their DID still works; the device that really
    // signed the post is refused.
    let home = ContactRequestHome::new().await;
    let victim = RemotePerson::new("Victim", home.now);
    let griefer = RemotePerson::declaring("Griefer", home.now, vec![victim.did().to_string()]);
    assert!(griefer.profile.authorizes_endpoint(victim.did()));
    home.post_in_community(&griefer);
    let ask = |profile_id: String| {
        home.post(
            PEOPLE_REQUEST_PATH,
            Some(&home.authority.people_token),
            serde_json::json!({ "profile_id": profile_id }),
        )
    };
    let (status, body) = ask(victim.did().to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["status"], "requested");
    let (status, body) = ask(griefer.chat.test_core().test_local_device_did()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(home.outgoing_requests().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn left_home_refuses_new_contact_intent_and_both_inbox_decisions_without_mutation() {
    let mut home = ContactRequestHome::new().await;
    let membership = Arc::new(
        crate::collaboration_release_network::CommunityMembership::load(home.dir.path(), NETWORK)
            .unwrap(),
    );
    home.service = home
        .service
        .clone()
        .with_community_membership(membership.clone());
    home.app = contact_request_router(home.dir.path(), &home.service, &home.chat);
    home.show(vec![home.remote.advertisement.clone()]);
    let participant_ref = home.remote.participant_ref();
    let (status, body) = home.request(Some(&home.chat_token), &participant_ref).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(home.outgoing_requests().len(), 1);
    let incoming = home.incoming_request();
    let inbox_token = issue_home_projection_launch_token_with_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        INBOX_CAPSULE_ID,
        &home.chat_context,
    )
    .unwrap();
    let before = home.contact_bytes();
    membership.set_joined(false).unwrap();
    let expected = crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL;

    let (status, body) = home.request(Some(&home.chat_token), &participant_ref).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, expected);
    assert_eq!(home.contact_bytes(), before);

    let advertisement_id =
        elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
            &home.remote.advertisement,
        );
    let (status, body) = home
        .post(
            "/api/apps/people/discovery/requests",
            Some(&home.authority.people_token),
            serde_json::json!({ "advertisement_id": advertisement_id }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, expected);
    assert_eq!(home.contact_bytes(), before);

    for prefix in ["contact-accept-request:", "contact-decline-request:"] {
        let (status, body) = home
            .post(
                "/api/apps/inbox/actions",
                Some(&inbox_token),
                serde_json::json!({ "action_id": format!("{prefix}{incoming}") }),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body, expected);
        assert_eq!(home.contact_bytes(), before);
        assert_eq!(
            home.store
                .pending_incoming_requests(home.now)
                .unwrap()
                .len(),
            1
        );
        assert!(home
            .store
            .stored_contact_decision_receipt(&incoming)
            .unwrap()
            .is_none());
    }
    assert!(home.store.discovery_enabled().unwrap());
    assert_eq!(home.outgoing_requests().len(), 1);

    membership.set_joined(true).unwrap();
    let (status, body) = home
        .post(
            "/api/apps/inbox/actions",
            Some(&inbox_token),
            serde_json::json!({ "action_id": format!("contact-accept-request:{incoming}") }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(home
        .store
        .pending_incoming_requests(home.now)
        .unwrap()
        .is_empty());
    assert!(home
        .store
        .stored_contact_decision_receipt(&incoming)
        .unwrap()
        .is_some());
    assert_eq!(home.store.snapshot().unwrap().contacts().len(), 1);
    assert_eq!(home.outgoing_requests().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn community_presence_choice_is_the_callers_own_and_separate_from_discovery() {
    let mut home = ContactRequestHome::new().await;
    let mut state = test_state(home.dir.path());
    state.collaboration_discovery_service = Some(home.service.clone());
    state.collaboration_presence_product_port = Some(
        crate::collaboration_presence::CollaborationPresenceProductPort::new(
            home.chat.test_core().clone(),
        )
        .unwrap()
        .with_presence_authority(crate::collaboration_presence_grant::test_authority()),
    );
    home.app = gateway_router(state.clone());
    const CHAT_PATH: &str = "/api/apps/chat-room/community-presence/request";
    const SYSTEM_PATH: &str = "/api/apps/system/community/presence";
    let contact_file = elastos_common::localhost::rooted_localhost_fs_path(
        home.dir.path(),
        &format!(
            "{}/.AppData/ElastOS/People/contact-state.json",
            home.store.localhost_root()
        ),
    )
    .unwrap();
    let contacts_before = std::fs::read(&contact_file).ok();
    let discovery_before = home.store.discovery_enabled().unwrap();

    // No token, or a body that names anyone, changes nothing.
    let (status, _) = home
        .post(SYSTEM_PATH, None, serde_json::json!({ "mode": "always" }))
        .await;
    assert!(status.is_client_error(), "{status}");
    let (status, _) = home
        .post(
            SYSTEM_PATH,
            Some(&home.authority.system_token),
            serde_json::json!({ "mode": "always", "principal_id": "someone-else" }),
        )
        .await;
    assert!(status.is_client_error(), "{status}");
    // Chat's token cannot choose for the person.
    let (status, _) = home
        .post(
            SYSTEM_PATH,
            Some(&home.chat_token),
            serde_json::json!({ "mode": "always" }),
        )
        .await;
    assert!(status.is_client_error(), "{status}");

    // Somebody writes in Community before this person has ever looked there.
    let profile_did = home.store.local_profile_did().to_string();
    let written = crate::notifications::sync_community_message_notification(
        home.dir.path(),
        &profile_did,
        ("test", "community"),
        1,
        None,
        crate::auth::now_ts(),
    );
    assert!(written.unwrap());
    let inbox = app_token_for_authority(home.dir.path(), INBOX_CAPSULE_ID, &home.authority);
    let app = home.app.clone();
    let news = async || {
        let path = "/api/apps/inbox/summary";
        let (_, body) = home_system::home_test_get_json(&app, path, &inbox, "null").await;
        let notifications = &body["notifications"];
        let entries = notifications["entries"].as_array().unwrap();
        let ours = entries.iter().filter(|e| e["kind"] == "community_message");
        (ours.count(), notifications["attention_count"].clone())
    };
    assert_eq!(news().await, (0, 0.into()), "Inbox starts empty");
    let people = require_carried_home_launch_token(
        home.dir.path(),
        &home.authority.people_token,
        &["people"],
    )
    .unwrap()
    .context;
    let shown_in_people = async || {
        use crate::api::people_app::{answer, PeopleCall};
        let call = PeopleCall::read("summary", serde_json::json!({})).unwrap();
        let since = std::time::Instant::now();
        let answered = answer(&state, &people, &call, since, || false, || true).await;
        answered["data"]["in_community"].as_bool().unwrap()
    };
    assert!(!shown_in_people().await);

    // Chat only asks; the answer stays the person's.
    let (status, body) = home
        .post(CHAT_PATH, Some(&home.chat_token), serde_json::json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["community_presence"], "requested");
    assert_eq!(body["joined"], true);
    assert_eq!(
        news().await,
        (0, 0.into()),
        "the question waits in Community"
    );

    // System's row is the caller's own choice and leaves Discovery and the
    // contact store exactly as they were.
    for (mode, expected) in [
        ("always", "always"),
        ("while_open", "while_open"),
        ("hidden", "hidden"),
    ] {
        let (status, body) = home
            .post(
                SYSTEM_PATH,
                Some(&home.authority.system_token),
                serde_json::json!({ "mode": mode }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains(&format!(r#""community_presence":"{expected}""#)),
            "{body}"
        );
        assert!(!body.contains("token"), "{body}");
        assert_eq!(
            news().await,
            (1, 1.into()),
            "{mode}: any answer brings its news"
        );
        assert_eq!(
            shown_in_people().await,
            mode != "hidden",
            "{mode}: People says whether others can see this person"
        );
    }
    assert_eq!(home.store.discovery_enabled().unwrap(), discovery_before);
    assert_eq!(std::fs::read(&contact_file).ok(), contacts_before);
}

/// Home and Inbox open while a file with their alerts cannot be read. The
/// file stays as it is, and what Home keeps elsewhere is still shown.
#[cfg(unix)]
#[tokio::test]
async fn home_and_inbox_open_when_an_alert_file_cannot_be_read() {
    for damaged in [
        "localhost://Local/Shared/System/Notifications/notifications.json",
        "localhost://Local/Shared/AppCapsules/chat-room/room/objects.json",
    ] {
        let home = ContactRequestHome::new().await;
        home.show(Vec::new());
        let waiting = home.incoming_request();
        crate::notifications::upsert_direct_message_notification(
            home.dir.path(),
            home.store.local_profile_did(),
            "direct:earlier",
            "Remote",
            home.now,
        )
        .unwrap();
        let file =
            elastos_common::localhost::rooted_localhost_fs_path(home.dir.path(), damaged).unwrap();
        assert!(file.is_file(), "{damaged}");
        std::fs::write(&file, b"not what Home wrote").unwrap();

        let inbox_token = issue_home_projection_launch_token_with_context(
            home.dir.path(),
            INBOX_CAPSULE_ID,
            INBOX_CAPSULE_ID,
            &home.chat_context,
        )
        .unwrap();
        for (path, token, page) in [
            (
                "/api/apps/home/summary",
                home.authority.home_token.as_str(),
                "http://localhost:61180",
            ),
            ("/api/apps/inbox/summary", inbox_token.as_str(), "null"),
        ] {
            let (status, opened) = home_test_get_json(&home.app, path, token, page).await;
            assert_eq!(status, StatusCode::OK, "{damaged} {path}: {opened}");
            let kinds = opened["notifications"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| {
                    (
                        entry["kind"].as_str().unwrap(),
                        entry["id"].as_str().unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            assert!(
                kinds.contains(&(
                    "contact_request",
                    format!("contact-request:{waiting}").as_str()
                )),
                "{damaged} {path}: {opened}"
            );
            assert_eq!(
                kinds.iter().any(|(kind, _)| *kind == "direct_message"),
                damaged.ends_with("objects.json"),
                "{damaged} {path}: {opened}"
            );
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"not what Home wrote");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn corrupt_contact_store_refuses_people_presence_and_community_cards() {
    let mut home = ContactRequestHome::new().await;
    let mut state = test_state(home.dir.path());
    state.collaboration_discovery_service = Some(home.service.clone());
    state.collaboration_chat_product_port = Some(home.chat.clone());
    state.collaboration_presence_product_port = Some(
        crate::collaboration_presence::CollaborationPresenceProductPort::new(
            home.chat.test_core().clone(),
        )
        .unwrap()
        .with_presence_authority(crate::collaboration_presence_grant::test_authority()),
    );
    home.app = gateway_router(state);

    let presence = home
        .app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("GET")
                .uri("/api/apps/people/presence")
                .header("x-elastos-home-token", home.authority.people_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let presence_status = presence.status();
    let presence_body = String::from_utf8(
        axum::body::to_bytes(presence.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(presence_status, StatusCode::OK, "{presence_body}");
    let presence_json: serde_json::Value = serde_json::from_str(&presence_body).unwrap();
    assert_eq!(presence_json["configured"], true);

    let start = home
        .app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/chat-room/session/start")
                .header("x-elastos-home-token", home.chat_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let start_status = start.status();
    let start_body = String::from_utf8(
        axum::body::to_bytes(start.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(start_status, StatusCode::OK, "{start_body}");

    let (poll_status, poll_body) = home
        .post(
            "/api/apps/chat-room/poll",
            Some(&home.chat_token),
            serde_json::json!({ "since": 0 }),
        )
        .await;
    assert_eq!(poll_status, StatusCode::OK, "{poll_body}");

    let object_uri = format!(
        "{}/.AppData/ElastOS/People/contact-state.json",
        home.store.localhost_root()
    );
    let path =
        elastos_common::localhost::rooted_localhost_fs_path(home.dir.path(), &object_uri).unwrap();
    crate::auth::write_protected_principal_root_object(
        home.dir.path(),
        home.store.principal_id(),
        home.store.localhost_root(),
        &object_uri,
        &path,
        b"{}",
    )
    .unwrap();
    assert!(home.store.read_only_snapshot().is_err());

    let presence = home
        .app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("GET")
                .uri("/api/apps/people/presence")
                .header("x-elastos-home-token", home.authority.people_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let presence_status = presence.status();
    let presence_body = String::from_utf8(
        axum::body::to_bytes(presence.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(
        presence_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{presence_body}"
    );
    assert!(
        presence_body.contains("invalid contact store"),
        "{presence_body}"
    );

    let (poll_status, poll_body) = home
        .post(
            "/api/apps/chat-room/poll",
            Some(&home.chat_token),
            serde_json::json!({ "since": 0 }),
        )
        .await;
    assert_eq!(
        poll_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{poll_body}"
    );
    assert!(poll_body.contains("invalid contact store"), "{poll_body}");

    let start = home
        .app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/chat-room/session/start")
                .header("x-elastos-home-token", home.chat_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let start_status = start.status();
    let start_body = String::from_utf8(
        axum::body::to_bytes(start.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(
        start_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{start_body}"
    );
    assert!(start_body.contains("invalid contact store"), "{start_body}");
}
