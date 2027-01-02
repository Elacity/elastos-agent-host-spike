//! A connection that keeps everything it is given, and what it can read.
//!
//! The two Homes here are real ones: their own keys and protected folders, the
//! built-in connection between them, and the services that messages go
//! through. `kept` holds every byte that a Home gave its connection.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use elastos_runtime::provider::{
    ProviderCarrierRoute, ProviderInvocation, ProviderInvocationTransport, ProviderRegistry,
    ProviderTransfer,
};
use elastos_runtime::signature::{generate_keypair, SigningKey};
use iroh::Watcher as _;
use serde_json::{json, Value};

use super::letter::{self, Letter};
use super::{is_on, NotForThisKey, SWITCH};
use crate::auth::now_ts;
use crate::carrier::sealed_stream::kept;
use crate::carrier::CarrierNode;
use crate::collaboration_contact_store::CollaborationContactStore;
use crate::collaboration_direct_messages::app_inbox::{tests::let_in, AppCall, Asker, NextEvent};
use crate::collaboration_direct_messages::DirectDeliveryStatus;
use crate::collaboration_discovery::CollaborationContactDecision;
use crate::collaboration_discovery_runtime::tests::{
    discovery_service_with_identity, durable_profile_identity, DurableProfileIdentity,
};
use crate::collaboration_discovery_runtime::CollaborationDiscoveryService;

mod recorded;
mod seams;
mod streams;

const WORDS: &str = "meet me at the old harbour at nine";
const FILE: &str = "localhost://WebSpaces/Home/Divorce papers.pdf";

pub(crate) fn switch(home: &Path, on: bool) {
    std::fs::write(home.join("config.toml"), format!("{SWITCH} = {on}\n")).unwrap();
}

struct Home {
    root: std::path::PathBuf,
    identity: DurableProfileIdentity,
    registry: Arc<ProviderRegistry>,
    service: CollaborationDiscoveryService,
    store: Arc<CollaborationContactStore>,
    node: CarrierNode,
    _keeper: Option<crate::key_keeper::tests::Kept>,
}

impl Home {
    /// `kept`: its keys are in a process of their own.
    async fn new(root: &Path, name: &str, trusted: &SigningKey, kept: bool) -> Self {
        let root = root.join(name);
        let identity = durable_profile_identity(&root, name, None, now_ts());
        let keeper = kept.then(|| crate::key_keeper::tests::keep(&root));
        let device = elastos_identity::runtime_signer(&root).unwrap();
        assert_eq!(device.key_here().is_none(), kept);
        let (registry, service, store, node) = discovery_service_with_identity(
            &root,
            trusted,
            device,
            vec![],
            &identity.principal_id,
            &identity.localhost_root,
            identity.profile.clone(),
        )
        .await;
        service
            .direct_message_service()
            .register_verified_context_for_test(store.clone(), identity.profile.clone())
            .unwrap();
        kept::from_now_on(node.endpoint.id());
        Self {
            root,
            identity,
            registry,
            service,
            store,
            node,
            _keeper: keeper,
        }
    }

    fn did(&self) -> &str {
        self.store.local_profile_did()
    }

    fn device(&self) -> &str {
        self.store.local_device_did()
    }

    /// Everything the connection of this Home was given, and all that somebody
    /// who keeps it can make of it without a key.
    fn kept(&self) -> Vec<u8> {
        readable(kept::by(self.node.endpoint.id()))
    }

    async fn call(
        &self,
        to: &Home,
        target: &str,
        op: &str,
        body: Value,
    ) -> Result<Value, elastos_runtime::provider::ProviderError> {
        let mut request = body;
        request["op"] = json!(op);
        self.registry
            .invoke_provider(ProviderInvocation {
                source: target.into(),
                target: target.into(),
                op: op.into(),
                request,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                    peer_did: to.device().into(),
                    timeout_ms: Some(5_000),
                    reply_wait_ms: Some(5_000),
                }),
            })
            .await
    }

    async fn ask(&self, app: &str, launch: &str, call: AppCall) -> Value {
        let asker = Asker {
            person: Some(self.store.principal_id()),
            app,
            launch,
            since: std::time::Instant::now(),
        };
        let_in(&self.registry, &asker, &call, || false).await
    }

    async fn send(&self, to: &Home, id: &str) -> Value {
        let message = json!({
            "message_id": id, "to": to.did(), "body": WORDS, "attachments": [FILE],
        });
        let message = AppCall::Send(serde_json::from_value(message).unwrap());
        self.ask("writer", "writer-1", message).await
    }
}

/// Base64 hides nothing, so what is written in it is written out, also when it
/// is inside itself.
pub(crate) fn readable(mut bytes: Vec<u8>) -> Vec<u8> {
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    // A cut piece is read as far as it goes.
    let config = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true);
    let decoder = GeneralPurpose::new(&base64::alphabet::STANDARD, config);
    let mut from = 0;
    for _ in 0..4 {
        let to = bytes.len();
        let mut more = Vec::new();
        let letter = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/');
        for run in bytes[from..to].split(|byte| !letter(byte)) {
            // One letter over holds no byte.
            let whole = run.len() - usize::from(run.len() % 4 == 1);
            if whole >= 16 {
                more.extend(decoder.decode(&run[..whole]).unwrap());
                more.push(b'\n');
            }
        }
        from = to;
        bytes.extend(more);
    }
    bytes
}

pub(crate) fn holds(bytes: &[u8], words: &str) -> bool {
    memchr::memmem::find(bytes, words.as_bytes()).is_some()
}

/// Two people in two Homes who are each other's contacts.
async fn two_friends(on: bool) -> (tempfile::TempDir, Home, Home) {
    two_friends_with(on, false).await
}

async fn two_friends_with(on: bool, kept: bool) -> (tempfile::TempDir, Home, Home) {
    let dir = tempfile::tempdir().unwrap();
    let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
    let anna = Home::new(dir.path(), "Anna Harbour", &trusted, kept).await;
    let ben = Home::new(dir.path(), "Ben Quay", &trusted, false).await;
    let now = now_ts();
    anna.service
        .send_profile_contact_request(&anna.store, ben.did(), &[], &anna.identity.profile, now)
        .await
        .unwrap();
    let asked = anna.store.resendable_outgoing_profile_contact_requests(now);
    ben.store
        .record_incoming_profile_contact_request(&asked.unwrap()[0], now)
        .unwrap();
    let waiting = ben.store.pending_incoming_requests(now).unwrap();
    ben.service
        .submit_contact_decision(
            &ben.store,
            &ben.identity.profile,
            waiting[0].request_hash(),
            CollaborationContactDecision::Accepted,
            now,
        )
        .await
        .unwrap();
    let decision = ben.store.resendable_profile_contact_decisions(now);
    let decision = decision.unwrap().remove(0);
    anna.store
        .record_profile_contact_decision(&decision.receipt, &decision.recipient_profile, now)
        .unwrap();
    for (one, other) in [(&anna, &ben), (&ben, &anna)] {
        let address = other.node.endpoint.watch_addr().get();
        one.node.memory_lookup.add_endpoint_info(address);
        switch(&one.root, on);
    }
    (dir, anna, ben)
}

/// Everything two people and their Homes say to each other: a chat message, an
/// app's message that names a file, what an app is told of it, a question about
/// a file in a folder, and words that come back in an answer.
async fn say_everything(anna: &Home, ben: &Home) {
    let conversation = anna.store.snapshot().unwrap().contacts()[0]
        .conversation_id()
        .to_string();
    let chat = anna.service.direct_message_service();
    let sent = chat
        .send_text(anna.did(), "chat-1", &conversation, WORDS, now_ts())
        .await;
    assert_eq!(sent.unwrap(), DirectDeliveryStatus::ReceiptSettled);
    let sent = anna.send(ben, "app-1").await;
    assert_eq!(sent["status"], "ok", "{sent}");
    let next = || AppCall::NextEvent(NextEvent::default());
    let got = ben.ask("reader", "reader-1", next()).await;
    assert_eq!(got["data"]["body"], WORDS, "{got}");
    assert_eq!(got["data"]["attachments"], json!([FILE]));
    let cid = "bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";
    let folder = json!({"cid": cid, "path": "Divorce papers.pdf", "local_only": true});
    // Ben's Home shares nothing. What counts is what was asked.
    let _ = anna.call(ben, "content", "fetch", folder).await;
    let words = base64::engine::general_purpose::STANDARD.encode(WORDS);
    let back = anna
        .call(ben, "did-message", "deliver", json!({"body": words}))
        .await;
    assert_eq!(back.unwrap()["data"]["body"], words);
}

/// Falsifiers, each alone: open the stream unsealed in `sealed_stream::open`,
/// or answer it unsealed in `sealed_stream::arrived`. The other Home refuses
/// such a call, and the chat message waits.
#[tokio::test]
async fn a_connection_that_keeps_everything_finds_nothing_to_read() {
    let said = [
        WORDS,
        "Divorce papers",
        "provider_invoke",
        "app_deliver",
        "collaboration",
    ];
    // Without the switch it reads all of it. So this connection keeps what
    // matters, and the search finds it.
    let (_dir, anna, ben) = two_friends(false).await;
    say_everything(&anna, &ben).await;
    for words in said {
        assert!(
            holds(&anna.kept(), words) || holds(&ben.kept(), words),
            "{words}"
        );
    }
    assert!(holds(&ben.kept(), WORDS), "the answer is kept too");
    assert!(holds(&anna.kept(), anna.did()) && holds(&anna.kept(), ben.did()));

    // The same whether a Home has its keys here or in a process of their own.
    // Falsifier: take the zeros that stand for a kept key in `Own::with`.
    for kept in [false, cfg!(feature = "passphrase-unlock")] {
        let (_dir, anna, ben) = two_friends_with(true, kept).await;
        say_everything(&anna, &ben).await;
        say_everything(&ben, &anna).await;
        for home in [&anna, &ben] {
            let all = home.kept();
            assert!(all.len() > 1_000, "the connection was given {}", all.len());
            for words in said {
                assert!(!holds(&all, words), "{words}");
            }
            for name in [anna.did(), ben.did(), anna.device(), ben.device()] {
                assert!(!holds(&all, name), "{name}");
            }
        }
        // What it can tell of a call is that it is sealed.
        let hello = String::from_utf8_lossy(super::stream::HELLO).into_owned();
        assert!(holds(&anna.kept(), &hello));
    }
}

/// Inside the stream for Ben's Home is a letter for Ben. Falsifier: hand the
/// call over as it is in `invoke_carrier_provider`, and this Home reads it with
/// no key of Ben's.
#[tokio::test]
async fn a_message_opens_only_with_the_key_of_the_person_it_is_for() {
    let (_dir, anna, ben) = two_friends(true).await;
    let message = json!({"op": "provider_invoke", "target": "collaboration-direct", "x": WORDS});
    let (request, answer) =
        super::call::meant_for(ben.did(), async { super::call::seal(&anna.root, &message) })
            .await
            .unwrap();
    assert!(!holds(&readable(request.to_string().into_bytes()), WORDS));
    // Ben's Home opens it for Ben, with his key.
    let (opened, reply) = super::call::open(&ben.root, &request).unwrap();
    assert_eq!(opened, message);
    let said = reply.seal(br#"{"ok":true}"#).unwrap();
    let said = super::call::open_answer(&json!({"answer": said}), &answer).unwrap();
    assert_eq!(said, json!({"ok": true}));
    // It is not Anna's, and not a letter for a Home either.
    let letter: Letter = serde_json::from_value(request["letter"].clone()).unwrap();
    for key in [&anna.identity.device_key, &ben.identity.device_key] {
        let key = ed25519_dalek::SigningKey::from_bytes(&key.to_bytes());
        assert!(letter::open(&key, "call", &letter).is_err());
    }
    let mut for_anna = request.clone();
    for_anna["to"] = json!(anna.did());
    assert!(super::call::open(&anna.root, &for_anna).is_err());
    assert!(super::call::open(&ben.root, &for_anna).is_err());
    // Only a call from person to person can be inside.
    for target in ["content", "model", "sealed", ""] {
        let inside = json!({"op": "provider_invoke", "target": target});
        let sealed = async { super::call::seal(&anna.root, &inside) };
        let (request, _) = super::call::meant_for(ben.did(), sealed).await.unwrap();
        assert!(super::call::open(&ben.root, &request).is_err(), "{target}");
    }
    // A service that forgets to say who is meant sends nothing.
    let before = kept::by(anna.node.endpoint.id()).len();
    let nobody = anna
        .call(&ben, "collaboration-direct", "app_deliver", json!({}))
        .await;
    assert!(nobody.unwrap_err().to_string().contains("names no person"));
    assert_eq!(kept::by(anna.node.endpoint.id()).len(), before);
}

/// Anna exchanged a stolen key. Once Ben's Home knows it, what it sends her opens
/// with the new key alone, also when her keys are in a process of their own.
/// Falsifiers, each alone: seal for the ID in `call::seal`, or answer the ID in
/// `key_to_write_to`, and the thief reads it while Anna cannot.
#[tokio::test]
async fn after_an_exchange_a_message_opens_with_the_new_key_only() {
    use crate::collaboration_profile_authority as authority;
    use crate::sealed::letterbox::ContactLetter;
    for kept in [false, true] {
        let (_dir, anna, ben) = two_friends_with(true, kept).await;
        let (did, person) = (anna.did(), &anna.identity);
        let (home, name, root) = (&anna.root, &person.principal_id, &person.localhost_root);
        let stolen = authority::with_profile_key(home, name, root, |key| key.clone()).unwrap();
        let passkey = &person.proof_binding_id;
        let next = authority::RenewalFileFor::AfterRenewal;
        let next = authority::new_renewal_file(home, name, root, passkey, next);
        let next = next.unwrap().to_bytes().unwrap();
        let files = authority::RenewalFiles {
            this_time: None,
            next_time: &next,
        };
        let yes = || Ok(());
        let renewed =
            authority::renew_identity_key(home, name, root, passkey, files, now_ts(), yes).unwrap();
        let renewals = &renewed.document().identity_renewals;
        assert_eq!(ben.store.key_to_write_to(did).unwrap(), did);
        crate::known_identity_keys::prove(&ben.root, did, renewals, true).unwrap();

        let message =
            json!({"op": "provider_invoke", "target": "collaboration-direct", "x": WORDS});
        let sealed = async { super::call::seal(&ben.root, &message) };
        let (request, _) = super::call::meant_for(did, sealed).await.unwrap();
        assert_eq!(request["to"], json!(did), "her Home finds her by her ID");
        assert_eq!(super::call::open(home, &request).unwrap().0, message);
        let letter: Letter = serde_json::from_value(request["letter"].clone()).unwrap();
        assert!(letter::open_as(&stolen, "call", &letter).unwrap().is_err());

        let key = ben.store.key_to_write_to(did).unwrap();
        assert_eq!(key, renewed.signed_envelope().signer_did());
        let left = ContactLetter::Request(b"a request".to_vec());
        let left = left.seal(did, &key).unwrap();
        let letter: Letter = serde_json::from_value(left["letter"].clone()).unwrap();
        assert!(ContactLetter::open(&anna.store, &letter).unwrap().is_some());
        assert!(letter::open_as(&stolen, "contact", &letter)
            .unwrap()
            .is_err());
    }
}

/// Falsifier: write the request readably when the answer says that the other
/// Home does not seal, and Anna's words are kept.
#[tokio::test]
async fn a_home_without_the_switch_gets_no_readable_words_from_one_with_it() {
    let (_dir, anna, ben) = two_friends(true).await;
    switch(&ben.root, false);
    let conversation = anna.store.snapshot().unwrap().contacts()[0]
        .conversation_id()
        .to_string();
    let chat = anna.service.direct_message_service();
    let sent = chat
        .send_text(anna.did(), "chat-1", &conversation, WORDS, now_ts())
        .await;
    assert_eq!(sent.unwrap(), DirectDeliveryStatus::Pending);
    let refused = anna.send(&ben, "app-1").await;
    assert_eq!(refused["code"], "rejected", "{refused}");
    let words = json!({"body": "aGVsbG8="});
    let refused = anna
        .call(&ben, "did-message", "deliver", words.clone())
        .await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.ends_with("not_sealing"), "{refused}");
    for words in [WORDS, "Divorce", anna.did(), "provider_invoke"] {
        assert!(!holds(&anna.kept(), words), "{words}");
    }

    // The other way round nothing of the owner's is lost: Ben's words were
    // readable before they came, so Anna gets them. What her Home answers is a
    // receipt. Everything else waits until Ben's Home seals too.
    let sent = ben.send(&anna, "app-2").await;
    assert_eq!(sent["status"], "ok", "{sent}");
    let got = AppCall::NextEvent(NextEvent::default());
    let got = anna.ask("reader", "reader-2", got).await;
    assert_eq!(got["data"]["body"], WORDS);
    let refused = ben.call(&anna, "did-message", "deliver", words).await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.ends_with("sealed_only"), "{refused}");
    for words in [WORDS, "Divorce"] {
        assert!(!holds(&anna.kept(), words), "{words}");
    }

    // The message that waited is still there and goes when Ben's Home seals.
    switch(&ben.root, true);
    chat.retry_pending(anna.did(), now_ts()).await.unwrap();
    let sent = chat
        .send_text(anna.did(), "chat-1", &conversation, WORDS, now_ts())
        .await;
    assert_eq!(sent.unwrap(), DirectDeliveryStatus::ReceiptSettled);
}

/// Falsifiers, each alone: drop one of the two checks of the switch in
/// `carrier_provider_invoke_registry`.
#[tokio::test]
async fn a_home_without_the_switch_answers_what_it_does_not_know_as_before() {
    let (_dir, anna, ben) = two_friends(false).await;
    let answers = async |target: &str, op: &str| {
        let before = kept::by(ben.node.endpoint.id()).len();
        let to = json!({"to": ben.did(), "letter": {"key": "", "words": ""}});
        anna.call(&ben, target, op, to).await.unwrap_err();
        let answer = kept::by(ben.node.endpoint.id()).split_off(before);
        String::from_utf8(answer).unwrap()
    };
    let unknown = answers("collaboration", "no_such_operation").await;
    assert!(unknown.contains("unsupported"), "{unknown}");
    for op in [super::letterbox::LEAVE, super::letterbox::TAKE] {
        assert_eq!(answers("collaboration", op).await, unknown, "{op}");
    }
    let unknown = answers("no-such-service", "call").await;
    assert!(unknown.contains("unauthorized_provider_target"));
    assert_eq!(answers(super::call::TARGET, "call").await, unknown);
}

/// The second place is where signed notices for everybody go. Words that
/// somebody hands in are held back there too. Falsifiers, each alone: drop the
/// check in `CarrierGossipSender::broadcast`, or send what is handed in with
/// `tell_everybody`.
#[tokio::test]
async fn a_broadcast_that_nobody_can_open_is_not_handed_over() {
    let (_dir, anna, _ben) = two_friends(false).await;
    for topic in ["__test/harbour", "__elastos_content/v1/harbour"] {
        switch(&anna.root, false);
        let say = async |words: &str| {
            let message = json!({"op": "gossip_send", "topic": topic, "message": words});
            anna.registry.send_raw("peer", &message).await.unwrap()
        };
        let join = json!({"op": "gossip_join", "topic": topic, "mode": "direct"});
        let joined = anna.registry.send_raw("peer", &join).await.unwrap();
        assert_eq!(joined["status"], "ok", "{joined}");
        let open = format!("in the open at {topic}");
        assert_eq!(say(&open).await["status"], "ok");
        assert!(holds(&anna.kept(), &open));
        switch(&anna.root, true);
        let held_back = say(WORDS).await;
        assert_eq!(held_back["broadcast"], "local_only", "{held_back}");
        assert!(!holds(&anna.kept(), WORDS), "{topic}");
    }
}

/// Falsifier: leave out `received::keep`, or write it into the folder of
/// another app.
#[tokio::test]
async fn what_an_app_receives_is_in_its_own_folder_before_the_app_has_it() {
    let (_dir, anna, ben) = two_friends(true).await;
    let publisher = elastos_identity::derive_did(&[9; 32]).1;
    let app = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
    let app = list_app(&ben.root, &publisher, app.into());
    assert_eq!(anna.send(&ben, "app-1").await["status"], "ok");
    let next = || AppCall::NextEvent(NextEvent::default());
    let got = ben.ask(&app, "harbour-1", next()).await;
    assert_eq!(got["data"]["body"], WORDS);
    let uri = super::received::place(&ben.store, &app, &got["data"]);
    let uri = uri.unwrap().unwrap();
    let own = crate::app_data::AppData::new(&publisher, "harbour");
    assert!(own.own_place(&uri).unwrap().contains("Received/"), "{uri}");
    let other = crate::app_data::AppData::new(&publisher, "quay");
    assert_eq!(other.own_place(&uri), None);
    let path = elastos_common::localhost::rooted_localhost_fs_path(&ben.root, &uri).unwrap();
    // On the disk it is sealed for Ben, and the app reads it as his.
    assert!(!holds(&readable(std::fs::read(&path).unwrap()), WORDS));
    let read = crate::auth::read_principal_root_object(
        &ben.root,
        ben.store.principal_id(),
        ben.store.localhost_root(),
        &uri,
        &path,
    );
    let read: Value = serde_json::from_slice(&read.unwrap()).unwrap();
    assert_eq!(read["schema"], "elastos.received/v1");
    assert_eq!(
        (&read["body"], &read["from"]),
        (&json!(WORDS), &json!(anna.did()))
    );
    assert_eq!(read["attachments"], json!([FILE]));
    // Handed out again, it is the same file.
    ben.ask(&app, "harbour-1", next()).await;
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );

    // An app that is not installed, and a Home without the switch, get their
    // messages as before.
    assert_eq!(anna.send(&ben, "app-2").await["status"], "ok");
    let got = ben.ask("not-installed", "other-1", next()).await;
    assert_eq!(got["data"]["body"], WORDS);
    let nowhere = super::received::place(&ben.store, "not-installed", &got["data"]);
    assert_eq!(nowhere.unwrap(), None);
    for home in [&anna, &ben] {
        switch(&home.root, false);
    }
    assert_eq!(anna.send(&ben, "app-3").await["status"], "ok");
    let got = ben.ask(&app, "harbour-2", next()).await;
    assert_eq!(got["data"]["message_id"], "app-3");
    let uri = super::received::place(&ben.store, &app, &got["data"]);
    let path =
        elastos_common::localhost::rooted_localhost_fs_path(&ben.root, &uri.unwrap().unwrap());
    assert!(!path.unwrap().exists());
}

/// Puts an app on the list of installed apps, and gives back its CID.
fn list_app(home: &Path, publisher_did: &str, cid: String) -> String {
    crate::app_install::list_app_for_test(
        home,
        crate::app_install::InstalledAppRecord {
            publisher_did: publisher_did.into(),
            app_name: "harbour".into(),
            active_cid: cid.clone(),
            active_version: "1.0.0".into(),
            wit_interfaces: None,
            access: None,
            approved_asks: vec![],
            previous_cid: None,
            pending_update: None,
            declined_cid: None,
            publisher_ticket: None,
            install_number: 0,
            updated_at: 0,
        },
    )
    .unwrap();
    cid
}

/// Falsifier: read anything but `true` as no, and an owner who wrote "yes"
/// believes something that is not so.
#[test]
fn the_switch_is_off_until_somebody_turns_it_on() {
    let home = tempfile::tempdir().unwrap();
    assert!(!is_on(home.path()));
    for (text, on) in [
        ("", false),
        ("developer_mode = true\n", false),
        ("seal_before_connection = false\n", false),
        ("seal_before_connection = true\n", true),
        ("seal_before_connection = \"yes\"\n", true),
        ("[broken", false),
        ("seal_before_connection = true\n[broken", true),
    ] {
        std::fs::write(home.path().join("config.toml"), text).unwrap();
        assert_eq!(is_on(home.path()), on, "{text}");
    }
}

/// A folder in the place of `config.toml` gives no bytes, also to an owner who
/// may read everything. Before anything was read, Home hands over nothing
/// readable. Falsifiers, each alone: read it as a yes, or as a no.
#[test]
fn a_config_that_gives_no_bytes_turns_the_switch_neither_on_nor_off() {
    for (before, on) in [
        (None, true),
        (Some("developer_mode = true\n"), false),
        (Some("seal_before_connection = true\n"), true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        if let Some(text) = before {
            std::fs::write(&config, text).unwrap();
            assert_eq!(is_on(home.path()), on);
            std::fs::remove_file(&config).unwrap();
        }
        std::fs::create_dir(&config).unwrap();
        assert!(std::fs::read(&config).is_err());
        assert_eq!(is_on(home.path()), on, "{before:?}");
        // As soon as it can be read, what it says counts.
        std::fs::remove_dir(&config).unwrap();
        switch(home.path(), !on);
        assert_eq!(is_on(home.path()), !on, "{before:?}");
    }
}

/// Falsifier: leave the look at the switch out of `belongs_to`.
#[tokio::test]
async fn a_home_reads_its_switch_before_its_connection_carries_anything() {
    for on in [true, false] {
        let home = tempfile::tempdir().unwrap();
        switch(home.path(), on);
        let key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let did = crate::crypto::encode_signing_key_did(&key);
        let node = crate::carrier::start_carrier_node(&key, &did, home.path().to_path_buf())
            .await
            .unwrap();
        // The first hand-over finds a folder in the place of `config.toml`.
        std::fs::remove_file(home.path().join("config.toml")).unwrap();
        std::fs::create_dir(home.path().join("config.toml")).unwrap();
        assert_eq!(is_on(home.path()), on);
        node.endpoint.close().await;
    }
}

/// Falsifiers, each alone: seal with the words' own length, leave the purpose
/// out, let every key agree, or number all answers the same.
#[test]
fn a_letter_says_nothing_to_anybody_else() {
    let key = |seed: u8| ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
    let (ben, cleo) = (key(1), key(2));
    let (short, answer) = letter::seal(&ben.verifying_key(), "call", b"no").unwrap();
    let (long, _) = letter::seal(&ben.verifying_key(), "call", WORDS.as_bytes()).unwrap();
    let length = |letter: &Letter| serde_json::to_vec(letter).unwrap().len();
    assert_eq!(length(&short), length(&long));
    assert_ne!(short, long);
    assert_eq!(letter::open(&ben, "call", &short).unwrap().0, b"no");
    assert_eq!(
        letter::open(&ben, "call", &long).unwrap().0,
        WORDS.as_bytes()
    );
    assert_eq!(
        letter::open(&ben, "contact", &short).err(),
        Some(NotForThisKey)
    );
    assert_eq!(
        letter::open(&cleo, "call", &short).err(),
        Some(NotForThisKey)
    );
    // Every changed byte, of the key and of the words.
    let whole = serde_json::to_value(&short).unwrap();
    for field in ["key", "words"] {
        let text = whole[field].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .unwrap();
        for at in [0, bytes.len() / 2, bytes.len() - 1] {
            let mut other = bytes.clone();
            other[at] ^= 1;
            let mut changed = whole.clone();
            changed[field] = json!(base64::engine::general_purpose::STANDARD.encode(other));
            let changed: Letter = serde_json::from_value(changed).unwrap();
            assert!(
                letter::open(&ben, "call", &changed).is_err(),
                "{field} {at}"
            );
        }
    }
    // A key that would share the same secret with everybody is no key.
    let everybody = std::array::from_fn(|at| u8::from(at == 0));
    let everybody = ed25519_dalek::VerifyingKey::from_bytes(&everybody).unwrap();
    assert!(letter::seal(&everybody, "call", b"no").is_err());
    // The same answer twice does not look the same, and only Anna opens it.
    let (_, reply) = letter::open(&ben, "call", &short).unwrap();
    let (first, second) = (reply.seal(b"yes").unwrap(), reply.seal(b"yes").unwrap());
    assert_ne!(first, second);
    assert_eq!(answer.open(&first).unwrap(), b"yes");
    let (_, other) = letter::seal(&ben.verifying_key(), "call", b"no").unwrap();
    assert!(other.open(&first).is_err());
}
