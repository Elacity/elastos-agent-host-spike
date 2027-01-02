//! Bob presses Alice's face in Home's sheet. The file goes to her as a message
//! and only her Home gets it from his, until he takes it back.

use super::*;

const LOOK: &str = "/api/apps/home/share-file/look";
const SEND: &str = "/api/apps/home/share-file/send";
const STOP: &str = "/api/apps/home/share-file/stop";
const LIST: &str = "/api/apps/home/share-file/list";

/// Bob's Home, and the Homes of Alice and Carol, whom he both knows.
struct Three {
    network: crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    alice: ServicesContactFixture,
    bob: ServicesContactFixture,
    carol: ServicesContactFixture,
    /// Somebody Bob does not know.
    dave: ServicesContactFixture,
    dirs: [tempfile::TempDir; 4],
    file: String,
}

async fn three() -> Three {
    let dirs = [(); 4].map(|()| tempfile::tempdir().unwrap());
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let home = |place: usize, name: &'static str| {
        services_contact_fixture(dirs[place].path(), name, bus.clone(), network.clone())
    };
    let alice = home(0, "Alice").await;
    let bob = home(1, "Bob").await;
    let carol = home(2, "Carol").await;
    let dave = home(3, "Dave").await;
    accept_services_contact(&alice, &bob);
    accept_services_contact(&bob, &carol);

    let dir = dirs[1].path();
    crate::carrier::tests::register_shared_content_receiver(&bob.registry, dir).await;
    crate::library::register_test_object(&bob.registry, dir).await;
    let root = crate::auth::principal_localhost_root(&bob.authority.principal_id);
    let file = format!("{root}/Documents/Rent contract 2027.txt");
    let three = Three {
        network,
        alice,
        bob,
        carol,
        dave,
        dirs,
        file,
    };
    three.write(b"the rent").await;
    three
}

impl Three {
    fn dir(&self) -> &std::path::Path {
        self.dirs[1].path()
    }

    async fn object(&self, op: &str, mut request: Value) -> Value {
        request["op"] = json!(op);
        request["principal_id"] = json!(self.bob.authority.principal_id);
        request["uri"] = json!(self.file);
        let registry = self.bob.registry.clone();
        Box::pin(crate::library::handle_object_provider_runtime_request(
            self.dir(),
            registry,
            &request,
        ))
        .await
    }

    async fn write(&self, bytes: &[u8]) {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        let written = self.object("write", json!({ "data": data })).await;
        assert_eq!(written["status"], "ok", "{written}");
    }

    async fn ask(&self, route: &str, body: Value) -> (StatusCode, Value) {
        let token = &self.bob.authority.home_token;
        home_shared_content_post(&self.bob.app, token, route, body).await
    }

    async fn look(&self) -> Value {
        let (status, body) = self.ask(LOOK, json!({ "uri": self.file })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    fn to_alice(&self, request_id: &str, note: &str) -> Value {
        json!({ "request_id": request_id, "uri": self.file, "person": did(&self.alice), "note": note })
    }

    /// What `who`'s Home hears when it asks Bob's for `cid`.
    async fn get(&self, who: &ServicesContactFixture, cid: &str) -> Result<(), String> {
        let key = iroh::PublicKey::from_bytes(&who.device_key.verifying_key().to_bytes()).unwrap();
        crate::carrier::admit_carrier_peer_content_fetch(crate::carrier::CarrierPeerContentFetch {
            registry: &self.bob.registry,
            data_dir: self.dir(),
            network: Some(&self.network),
            transport: &crate::carrier::iroh_transport_observation(&key).unwrap(),
            request: &json!({ "cid": cid }),
            count_read: true,
        })
        .await
        .map_err(|refusal| refusal.to_string())
    }

    /// The messages Bob sent to Alice, and to Carol.
    fn sent(&self, to: &ServicesContactFixture) -> Vec<String> {
        let snapshot = self.bob.store.snapshot().unwrap();
        let contact = (snapshot.contacts().iter())
            .find(|contact| contact.remote_profile_did() == did(to))
            .unwrap();
        let service = self.bob.discovery_service.direct_message_service();
        let conversation = contact.conversation_id();
        service
            .message_summaries(&self.bob.store, &self.bob.profile, conversation, now_ts())
            .unwrap()
            .into_iter()
            .map(|message| message.text)
            .collect()
    }
}

fn did(who: &ServicesContactFixture) -> String {
    who.profile.document().profile_did.clone()
}

fn link(message: &str) -> String {
    let (_, cid) = message.rsplit_once("elastos://").unwrap();
    cid.to_string()
}

#[tokio::test]
async fn a_file_goes_to_one_contact_as_a_message_and_comes_back() {
    let three = three().await;
    let sheet = three.look().await;
    let people = sheet["people"].as_array().unwrap();
    let names: Vec<_> = people
        .iter()
        .map(|one| one["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Alice", "Carol"], "{sheet}");
    assert_eq!(sheet["file"]["name"], "Rent contract 2027.txt");
    assert_eq!(sheet["file"]["size_bytes"], 8);
    assert_eq!(sheet["access"], json!([]));

    let (status, sent) = three
        .ask(SEND, three.to_alice("press-0001", " Please sign. "))
        .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["name"], "Alice");
    assert_eq!(
        sent["arrived"], false,
        "her Home does not answer in this test"
    );
    assert_eq!(sent["note_sent"], true);
    let messages = three.sent(&three.alice);
    let cid = link(&messages[0]);
    let post = format!("Rent contract 2027.txt · 8 B · elastos://{cid}");
    assert_eq!(messages, [post, "Please sign.".to_string()]);
    assert!(three.sent(&three.carol).is_empty());

    assert_eq!(three.get(&three.alice, &cid).await, Ok(()));
    // For everybody else, contact or not, this file is not here at all.
    let unknown = crate::carrier::tests::raw_bytes_cid(b"nobody has this");
    let nothing = three.get(&three.alice, &unknown).await.unwrap_err();
    assert_eq!(three.get(&three.carol, &cid).await.unwrap_err(), nothing);
    assert_eq!(three.get(&three.dave, &cid).await.unwrap_err(), nothing);

    let sheet = three.look().await;
    assert_eq!(sheet["access"][0]["name"], "Alice", "{sheet}");
    assert_eq!(sheet["access"][0]["contact"], true);
    assert_eq!(sheet["access"][0]["earlier_version"], false);
    assert!(sheet["everyone"].is_null());
    let (_, list) = three.ask(LIST, json!({})).await;
    assert_eq!(list["files"][0]["uri"], three.file, "{list}");
    assert_eq!(list["files"][0]["access"][0]["name"], "Alice");

    // "Who may do what" names her too, and ends it there.
    let system = &three.bob.authority.system_token;
    let page = "/api/apps/system/rights";
    let (_, rights) = home_test_get_json(&three.bob.app, page, system, "null").await;
    let hers = &rights["rows"][0];
    assert_eq!(hers["name"], "Alice", "{rights}");
    let says =
        json!(["Can open ", {"name": "Rent contract 2027.txt"}, ", which you shared with them."]);
    assert_eq!(hers["rights"][0]["says"], says);
    assert_eq!(hers["can_end"], true);
    assert!(!unread_files(&rights), "{rights}");

    // A second press of the same sheet is the same message.
    let (status, _) = three
        .ask(SEND, three.to_alice("press-0001", "Please sign."))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(three.sent(&three.alice).len(), 2);

    let stop = json!({ "uri": three.file, "person": did(&three.alice) });
    let (status, body) = three.ask(STOP, stop).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(three.get(&three.alice, &cid).await.unwrap_err(), nothing);
    assert_eq!(three.look().await["access"], json!([]));
    assert_eq!(three.ask(LIST, json!({})).await.1["files"], json!([]));
}

/// Whether the page says that some shared files could not be read. No process for
/// apps runs in this test, so the page says that of the apps.
fn unread_files(rights: &Value) -> bool {
    let unread = rights["unread"].as_array().unwrap();
    unread.contains(&json!("files"))
}

/// The page where a person looks who can use their things also ends a share, and
/// says so when it cannot read all of them.
#[tokio::test]
async fn a_share_with_one_person_ends_where_all_rights_stand() {
    let three = three().await;
    let system = &three.bob.authority.system_token;
    let page = "/api/apps/system/rights";
    for request in ["press-0001", "press-0002"] {
        let (status, sent) = three.ask(SEND, three.to_alice(request, "")).await;
        assert_eq!(status, StatusCode::OK, "{sent}");
    }
    let cid = link(&three.sent(&three.alice)[0]);
    assert_eq!(three.get(&three.alice, &cid).await, Ok(()));
    let (_, rights) = home_test_get_json(&three.bob.app, page, system, "null").await;
    assert_eq!(rights["rows"].as_array().unwrap().len(), 1, "{rights}");

    // A record that nobody can read does not make the list look complete.
    let root = crate::auth::principal_localhost_root(&three.bob.authority.principal_id);
    let shares = elastos_common::localhost::rooted_localhost_fs_path(
        three.dir(),
        &format!("{root}/.AppData/LocalHost/.Runtime/Library/SharedWith"),
    )
    .unwrap();
    let folder = std::fs::read_dir(&shares).unwrap().next().unwrap().unwrap();
    let broken = folder.path().join("broken.json");
    std::fs::write(&broken, b"{").unwrap();
    let (_, unsure) = home_test_get_json(&three.bob.app, page, system, "null").await;
    assert!(unread_files(&unsure), "{unsure}");
    assert_eq!(unsure["rows"], rights["rows"], "what Home can read stays");
    std::fs::remove_file(&broken).unwrap();

    let take_back = "/api/apps/system/rights/take-back";
    let id = json!({ "id": rights["rows"][0]["id"] });
    let app = &three.bob.app;
    let (status, after) = home_shared_content_post(app, system, take_back, id.clone()).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["rows"], json!([]));
    three.get(&three.alice, &cid).await.unwrap_err();
    // Another page that still shows it hears that it changed.
    let (status, _) = home_shared_content_post(app, system, take_back, id).await;
    assert_ne!(status, StatusCode::OK);
}

#[tokio::test]
async fn only_home_itself_shares_and_only_with_a_contact() {
    let three = three().await;
    let library = projection_launch_token_for_authority_context(
        three.dir(),
        LIBRARY_CAPSULE_ID,
        &three.bob.authority,
    );
    let stop = json!({ "uri": three.file });
    for (route, body) in [
        (LOOK, json!({ "uri": three.file })),
        (SEND, three.to_alice("press-0001", "")),
        (STOP, stop),
        (LIST, json!({})),
    ] {
        let app = &three.bob.app;
        let (status, body) = home_shared_content_post(app, &library, route, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{route}: {body}");
    }
    let mut stranger = three.to_alice("press-0002", "");
    stranger["person"] = json!(did(&three.dave));
    let (status, body) = three.ask(SEND, stranger).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "not_a_contact");
    let mut long = three.to_alice("press-0003", "");
    long["note"] = json!("x".repeat(2_001));
    assert_eq!(three.ask(SEND, long).await.0, StatusCode::BAD_REQUEST);
    let mut stale = three.to_alice("press-0004", "");
    stale["revision"] = json!("rev:what the person did not see");
    let (status, body) = three.ask(SEND, stale).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("stale_revision"))
    );
    assert!(three.sent(&three.alice).is_empty());
    assert_eq!(three.look().await["access"], json!([]));
}

#[tokio::test]
async fn a_message_that_home_cannot_keep_shares_nothing() {
    let three = three().await;
    // Bob sent another text under this request already, so Home refuses it.
    let (_, first) = three.ask(SEND, three.to_alice("press-0001", "")).await;
    assert_eq!(first["name"], "Alice", "{first}");
    let cid = link(&three.sent(&three.alice)[0]);
    let stop = json!({ "uri": three.file, "person": did(&three.alice) });
    assert_eq!(three.ask(STOP, stop).await.0, StatusCode::OK);
    three.write(b"another rent").await;
    let mut other = three.to_alice("press-0001", "");
    other["uri"] = json!(three.file);
    // The ended share answers for its request, and nothing opens again.
    let (status, body) = three.ask(SEND, other).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("withdrawn"))
    );

    let copy = three.file.replace("contract", "agreement");
    let written = {
        let mut request = json!({ "data": "cmVudA==" });
        request["op"] = json!("write");
        request["principal_id"] = json!(three.bob.authority.principal_id);
        request["uri"] = json!(copy);
        let registry = three.bob.registry.clone();
        Box::pin(crate::library::handle_object_provider_runtime_request(
            three.dir(),
            registry,
            &request,
        ))
        .await
    };
    assert_eq!(written["status"], "ok", "{written}");
    let mut clash = three.to_alice("press-0001", "");
    clash["uri"] = json!(copy);
    let (status, body) = three.ask(SEND, clash).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["code"], "not_sent");
    assert_eq!(three.sent(&three.alice).len(), 1);
    let (_, sheet) = three.ask(LOOK, json!({ "uri": copy })).await;
    assert_eq!(sheet["access"], json!([]), "{sheet}");
    assert!(three.get(&three.alice, &cid).await.is_err());
}

#[tokio::test]
async fn the_sheet_shows_and_ends_what_all_contacts_can_open() {
    let three = three().await;
    let published = three.object("publish", json!({})).await;
    assert_eq!(published["status"], "ok", "{published}");
    let cid = published["data"]["cid"].as_str().unwrap().to_string();
    assert_eq!(three.look().await["everyone"], json!({ "contacts": 2 }));
    assert_eq!(three.get(&three.carol, &cid).await, Ok(()));
    let (status, body) = three.ask(STOP, json!({ "uri": three.file })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(three.look().await["everyone"].is_null());
    assert!(three.get(&three.carol, &cid).await.is_err());

    // Somebody took the file away without Home. Nobody gets it meanwhile, and
    // the sheet still ends it: it stays ended when the file is there again.
    let published = three.object("publish", json!({})).await;
    assert_eq!(published["status"], "ok", "{published}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(three.dir(), &three.file);
    let path = path.unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(three.get(&three.carol, &cid).await.is_err());
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(three.get(&three.carol, &cid).await, Ok(()));
    std::fs::remove_file(&path).unwrap();
    let sheet = three.look().await;
    assert_eq!(sheet["everyone"], json!({ "contacts": 2 }), "{sheet}");
    assert!(sheet["cannot"].is_string(), "{sheet}");
    let (status, body) = three.ask(STOP, json!({ "uri": three.file })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    std::fs::write(&path, &bytes).unwrap();
    assert!(three.get(&three.carol, &cid).await.is_err());
}

/// Bob shares with Alice as every Home does, by a message. She finds the files
/// under Bob's address, `did://`, and an app reads them there like a folder. The
/// Home of Bob knows nothing of such addresses.
#[tokio::test]
async fn what_somebody_shares_has_an_address_by_that_person() {
    use crate::built_webspaces::{asked_by, by_did::Shelf, open_by_did};
    let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let home = |place: usize, name: &'static str| {
        services_contact_fixture(dirs[place].path(), name, bus.clone(), network.clone())
    };
    let (alice, bob) = (home(0, "Alice").await, home(1, "Bob").await);
    accept_services_contact_pair(&alice, &bob);
    let alice_dir = dirs[0].path();

    // Bob's Home holds the file and gives it to Alice.
    let bytes = b"the rent is due on Monday".to_vec();
    let cid = crate::carrier::tests::raw_bytes_cid(&bytes);
    let gone = crate::carrier::tests::raw_bytes_cid(b"a file that Bob took back");
    let (_, bob_device) = elastos_identity::load_or_create_did(dirs[1].path()).unwrap();
    let bob_home = crate::carrier::tests::start_content_holder_runtime_as(
        ed25519_dalek::SigningKey::from_bytes(&bob.device_key.to_bytes()),
        bob_device.clone(),
        std::collections::BTreeMap::from([(String::new(), bytes.clone())]),
        Arc::new(std::sync::Mutex::new(Vec::new())),
        crate::carrier::tests::HolderBehavior::default(),
    )
    .await;
    bob_home.publish(&cid);
    let node_dir = tempfile::tempdir().unwrap();
    let (node_key, node_did) = elastos_identity::derive_did(&[204; 32]);
    let node = crate::carrier::start_isolated_carrier_node_with_registry(
        &node_key,
        &node_did,
        node_dir.path().to_path_buf(),
        Some(Arc::downgrade(&alice.registry)),
    );
    let node = node.await.unwrap();
    let invoker = crate::carrier::CarrierProviderInvoker::with_carrier_endpoint_and_registry(
        node.endpoint.clone(),
        Arc::downgrade(&alice.registry),
    );
    alice.registry.set_carrier_invoker(Arc::new(invoker)).await;
    node.memory_lookup.add_endpoint_info(bob_home.addr.clone());
    crate::carrier::tests::register_shared_content_receiver(&alice.registry, alice_dir).await;

    // The messages of a Home from before this address, and one that is a text.
    let now = now_ts();
    for (dir, person) in [(alice_dir, &alice), (dirs[1].path(), &bob)] {
        let service = &person.discovery_service;
        service.register_runtime_owned_contexts(dir).unwrap();
    }
    let contacts = bob.store.snapshot().unwrap();
    let to_alice = contacts.contacts()[0].conversation_id().to_string();
    for (at, text) in [
        (1, format!("Rent.txt · 25 B · elastos://{cid}")),
        (2, "Please pay.".to_string()),
        (3, format!("Rent.txt · 25 B · elastos://{gone}")),
    ] {
        let messages = bob.discovery_service.direct_message_service();
        let sent = messages.persist_outgoing_for_test(
            &did(&bob),
            &format!("share:press-000{at}:file"),
            &to_alice,
            &did(&alice),
            &text,
            now - 10 + at,
        );
        let messages = alice.discovery_service.direct_message_service();
        let received = messages.receive_for_test(&sent.unwrap(), &bob_device, now);
        received.unwrap();
    }

    let shelf = Shelf::new(alice_dir, &alice.registry, alice.discovery_service.clone());
    open_by_did(&alice.registry, shelf, false).await;
    let person = alice.authority.principal_id.clone();
    let ask = |person: Option<String>, op: &'static str, path: String| {
        let registry = alice.registry.clone();
        async move {
            let request = json!({"op": op, "path": path, "token": ""});
            let answer = registry.send_raw("webspace", &request);
            asked_by(person.as_deref(), None, answer).await.unwrap()
        }
    };
    let as_alice = |op, path: String| ask(Some(person.clone()), op, path);
    let key = |who: &ServicesContactFixture| did(who).trim_start_matches("did:").to_string();
    let folder = format!("localhost://WebSpaces/did/{}", key(&bob));

    let people = as_alice("list", "localhost://WebSpaces/did".into()).await;
    let own = format!("did://{}", key(&alice));
    assert_eq!(people["data"][0]["address"], json!(own), "{people}");
    assert_eq!(people["data"][1]["title"], "Bob", "{people}");
    let by_name = people["data"][1]["name"].as_str().unwrap().to_string();
    assert!(by_name.starts_with("Bob ("), "{by_name}");
    let files = as_alice("list", folder.clone()).await;
    let names = files["data"].as_array().unwrap();
    assert_eq!(names.len(), 2, "{files}");
    assert_eq!(names[0]["name"], "Rent.txt");
    assert_eq!(names[1]["name"], "Rent (2).txt");
    let address = format!("did://{}/Rent.txt", key(&bob));
    assert_eq!(names[0]["address"], json!(address));

    // Every way to write the address leads to the one file.
    for path in [
        format!("{folder}/Rent.txt"),
        format!("DID://{}/Rent.txt", key(&bob)),
        format!("localhost://WebSpaces/did/{by_name}/Rent.txt"),
    ] {
        let read = as_alice("read", path).await;
        assert_eq!(read["data"]["content"], json!(bytes), "{read}");
    }
    // What Bob took back is refused by Bob's Home, and Alice reads so.
    let refused = as_alice("read", format!("{folder}/Rent (2).txt")).await;
    assert_eq!(refused["code"], "not_found", "{refused}");
    let told = refused["message"].as_str().unwrap();
    assert!(told.contains("no longer shared"), "{told}");
    let refused = as_alice("read", format!("{folder}/Other.txt")).await;
    assert_eq!(refused["code"], "not_found", "{refused}");

    // The file came for Alice alone. The one that did not come left no note.
    let may = |who: &str, cid: &str| crate::library::may_read_here(alice_dir, cid, who);
    assert_eq!(may(&person, &cid), Some(true));
    assert_eq!(may("person:local:other", &cid), Some(false));
    assert_eq!(may("person:local:other", &gone), Some(true));

    // Nobody writes there, nobody without a name reads there, and the address of
    // somebody whom Alice does not know shows nothing.
    let refused = as_alice("write", format!("{folder}/New.txt")).await;
    assert_eq!(refused["code"], "operation_not_allowed", "{refused}");
    for nobody in [None, Some("person:local:nobody".to_string())] {
        let refused = ask(nobody, "read", format!("{folder}/Rent.txt")).await;
        assert_eq!(refused["status"], "error", "{refused}");
    }
    let stranger = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
    let stranger = crate::crypto::encode_signing_key_did(&stranger);
    let stranger = stranger.trim_start_matches("did:");
    let refused = as_alice("list", format!("localhost://WebSpaces/did/{stranger}")).await;
    assert_eq!(refused["code"], "not_found", "{refused}");
    // Once it was opened, it is here also when Bob's Home is not there.
    drop(bob_home);
    let read = as_alice("read", format!("{folder}/Rent.txt")).await;
    assert_eq!(read["data"]["content"], json!(bytes), "{read}");
}
