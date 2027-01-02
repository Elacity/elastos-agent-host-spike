//! Numbers between real Homes: two or three with their own folders, Profiles and
//! connections in one process. Alice keeps the book; Bob asks it from his Home.
use super::super::app_inbox::{tests::let_in, AppCall, Asker, APP_DELIVER_OP};
use super::*;
use crate::collaboration_contact_store::CollaborationContactStore;
use crate::collaboration_discovery_runtime::tests::{
    discovery_service_with_identity, durable_profile_peer_pair, DurableProfileIdentity,
    DurableProfilePeerPair,
};
use crate::collaboration_discovery_runtime::CollaborationDiscoveryService;
use ed25519_dalek::SigningKey;
use serde_json::json;

const NOT_A_CONTACT: &str = "this person is not one of your verified contacts";

/// One Home with the person who uses it.
pub(crate) struct Home {
    data: PathBuf,
    person: String,
    id: String,
    device: String,
    pub(crate) numbers: CollaborationDirectMessageService,
}

impl Home {
    fn new(
        data: PathBuf,
        identity: &DurableProfileIdentity,
        service: &CollaborationDiscoveryService,
        store: &Arc<CollaborationContactStore>,
    ) -> Self {
        let numbers = service.direct_message_service();
        let registered =
            numbers.register_verified_context_for_test(store.clone(), identity.profile.clone());
        registered.unwrap();
        Self {
            data,
            person: identity.principal_id.clone(),
            id: identity.profile.document().profile_did.clone(),
            device: crate::crypto::encode_signing_key_did(&identity.device_key),
            numbers,
        }
    }

    pub(crate) fn switch(&self, value: &str) {
        let keeper = NumberKeeper::read(value).unwrap();
        crate::config_file::update(&self.data, |table| {
            table.insert(crate::config_file::NUMBERS_KEY.into(), value.into());
            Ok(())
        })
        .unwrap();
        assert_eq!(number_keeper(&self.data).unwrap(), keeper);
    }

    pub(crate) fn view(&self) -> NumberView {
        self.numbers.number_view(&self.data, &self.person)
    }

    async fn take(&self) -> ElastosNumber {
        self.try_to_take().await.unwrap();
        self.view().number.expect("a number")
    }

    pub(crate) async fn try_to_take(&self) -> Result<(), String> {
        let taken = self.numbers.take_number(&self.person, 8, None, None).await;
        taken.map_err(String::from)
    }

    async fn look_again(&self) -> NumberView {
        self.numbers.look_again(&self.person).await;
        self.view()
    }

    /// Bob's Home says that he is here, with the number that it knows.
    async fn say_here(&self) -> NumberView {
        let (context, desk) = self.at_desk();
        self.numbers.say_here(&context, &desk).await;
        self.view()
    }

    /// One of their own that rests, or the one that somebody offers as System
    /// showed it last.
    async fn take_again(&self, number: &ElastosNumber) -> Result<(), &'static str> {
        let offers = self.view().offers.into_iter();
        let mut offers = offers.filter(|offer| offer.number == *number);
        let from = offers.next().and_then(|offer| offer.from);
        let (again, from) = (Some(number.clone()), from.as_deref());
        let taken = self.numbers.take_number(&self.person, 8, again, from);
        taken.await
    }

    fn at_desk(&self) -> (DirectContext, Desk) {
        self.numbers.at_desk(&self.person).unwrap()
    }

    fn list(&self) -> Mine {
        mine(&self.data, &self.id, &self.at_desk().1.book()).unwrap()
    }

    /// Offers the number in use to the only contact, or to nobody any more.
    async fn offer(&self, really: bool) {
        let view = self.view();
        let to = really.then_some(view.contacts[0].id.as_str());
        let number = view.number.expect("a number");
        let offered = self.numbers.offer_number(&self.person, &number, to);
        offered.await.unwrap();
    }

    async fn give_back(&self) -> Result<bool, &'static str> {
        let number = self.view().number.expect("a number");
        self.numbers.give_number_back(&self.person, &number).await
    }

    /// A request to become contacts, by a number, for the one who was seen.
    async fn may_ask(&self, typed: &str, saw: Option<&str>) -> Result<String, &'static str> {
        let whose = self
            .numbers
            .person_of_number(&self.data, &self.person, typed);
        whose.await.unwrap()?.whom_to_ask(saw)
    }

    async fn whose(&self, number: &ElastosNumber) -> Whose {
        let whose = self.numbers.whose_number(&self.person, number.digits());
        whose.await.unwrap()
    }

    async fn look_up(&self, number: &ElastosNumber) -> Result<Found, Refused> {
        let (context, desk) = self.at_desk();
        let looked = self.numbers.look_up(&context, &desk, number, ASK_WAIT);
        looked.await
    }

    /// The number that this person has while the built-in connection is in use.
    pub(crate) fn built_in_number(&self) -> Option<ElastosNumber> {
        let desk = Desk {
            keeper: NumberKeeper::ThisHome,
            connection: "built-in".into(),
            issuer: self.device.clone(),
        };
        let card = self.numbers.own_card(&self.data, &desk, &self.id);
        card.unwrap().map(|card| card.number)
    }

    pub(crate) async fn name_of(&self, number: &str) -> Result<Option<String>, String> {
        let whose = self.numbers.whose_number(&self.person, number).await;
        whose
            .map(|whose| whose.name)
            .map_err(|why| why.words.to_string())
    }

    async fn app(&self, call: Value) -> Value {
        let call: AppCall = serde_json::from_value(call).unwrap();
        let asker = Asker {
            person: Some(&self.person),
            app: "caller",
            launch: "caller-1",
            since: Instant::now(),
        };
        let registry = self.numbers.inner.registry.held().unwrap();
        let_in(&registry, &asker, &call, || false).await
    }

    /// What an app of this Home hears when it sends to `to`.
    async fn send(&self, to: &str, id: &str) -> Value {
        let message = json!({"message_id": id, "to": to, "body": "Hello", "attachments": []});
        self.app(json!({ "send": message })).await
    }

    async fn next(&self, finished: Option<u64>) -> Value {
        self.app(json!({ "next_event": { "finished": finished } }))
            .await["data"]
            .clone()
    }

    /// The book of this Home answers a line that another device signed.
    fn hand_in(&self, said: &Said) -> Result<Answer, Refused> {
        let answered = self
            .numbers
            .answer_here(&self.data, "built-in", said, said.device());
        answered
    }
}

/// A person with a Profile in a Home that is there already.
pub(crate) async fn person_in(data: &Path) -> Home {
    person_with_store(data, data).await
}

async fn person_with_store(data: &Path, store_root: &Path) -> Home {
    use crate::collaboration_discovery_runtime::tests as people;
    let identity = people::durable_profile_identity(data, "Alice", None, now_ts());
    let signer = SigningKey::from_bytes(&[73; 32]);
    let network = people::signed_profile("numbers-test", &signer, vec![]);
    let device = crate::crypto::encode_signing_key_did(&identity.device_key);
    let store = CollaborationContactStore::new(
        store_root,
        &identity.principal_id,
        &identity.localhost_root,
        network.clone(),
        &identity.profile,
        &device,
    );
    let key = SigningKey::from_bytes(&identity.device_key.to_bytes());
    let service = CollaborationDiscoveryService::new(key, network, Default::default());
    let service = service.await.unwrap();
    Home::new(
        data.to_path_buf(),
        &identity,
        &service,
        &Arc::new(store.unwrap()),
    )
}

/// The office of `examples/connection-module/same_computer_numbers.rs`: a book
/// whose cards `issuer` signs. It answers `questions` questions and ends.
pub(crate) fn office(
    listener: std::net::TcpListener,
    connection: String,
    issuer: SigningKey,
    questions: usize,
) -> std::thread::JoinHandle<()> {
    use std::io::{Read, Write};
    std::thread::spawn(move || {
        let mut book = Book::new(&connection);
        let random = |bytes: &mut [u8]| rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, bytes);
        let mut issuer = LocalIssuer::new(issuer, random);
        for _ in 0..questions {
            let (mut caller, _) = listener.accept().unwrap();
            let mut length = [0; 4];
            caller.read_exact(&mut length).unwrap();
            let mut said = vec![0; u32::from_be_bytes(length) as usize];
            caller.read_exact(&mut said).unwrap();
            let said: Said = serde_json::from_slice(&said).unwrap();
            let answer = book.answer(&said, None, &read_profile, &mut issuer, now_ts());
            let answer = serde_json::to_vec(&to_wire(&answer)).unwrap();
            caller
                .write_all(&(answer.len() as u32).to_be_bytes())
                .unwrap();
            caller.write_all(&answer).unwrap();
        }
    })
}

fn address(number: &ElastosNumber) -> String {
    format!("elastos://messaging:{number}")
}

fn words(answer: &Value) -> &str {
    answer["message"].as_str().unwrap_or("no refusal")
}

/// Each Home learns where the other one listens, once both do.
async fn introduce(one: &crate::carrier::CarrierNode, other: &crate::carrier::CarrierNode) {
    for (to, from) in [(one, other), (other, one)] {
        let at = crate::carrier::tests::wait_for_direct_endpoint_addr(&from.endpoint).await;
        to.memory_lookup.set_endpoint_info(at);
    }
}

async fn alice_and_bob(root: &Path) -> (DurableProfilePeerPair, Home, Home) {
    let pair = durable_profile_peer_pair(root).await;
    introduce(&pair._node_a, &pair._node_b).await;
    let alice = Home::new(
        root.join("a"),
        &pair.identity_a,
        &pair.service_a,
        &pair.store_a,
    );
    let bob = Home::new(
        root.join("b"),
        &pair.identity_b,
        &pair.service_b,
        &pair.store_b,
    );
    (pair, alice, bob)
}

/// Falsifiers: read no switch in `desk`; let `look_up` skip the
/// book.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_reaches_a_person_by_number_and_only_while_numbers_are_on() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;

    // Off: a number is no person, nothing is shown and nobody is answered.
    let to_nobody = alice.send("elastos://messaging:1234-5678", "off-1").await;
    assert_eq!(
        (to_nobody["code"].as_str(), words(&to_nobody)),
        (Some("rejected"), NOT_A_CONTACT)
    );
    assert!(!alice.view().on);
    bob.switch(&alice.device);
    let asked = bob.numbers.take_number(&bob.person, 8, None, None).await;
    assert_eq!(asked.unwrap_err(), "The number could not be looked up now.");
    assert!(!folder(&alice.data).exists());

    alice.switch("here");
    let (bobs, alices) = (bob.take().await, alice.take().await);
    assert_ne!(bobs, alices);
    let view = alice.view();
    assert_eq!(view.keeper_id.as_ref(), Some(&alice.device));
    assert!(view.stand_in && view.problem.is_none());
    assert_eq!(bob.view().keeper_id, None);
    assert_eq!(bob.view().problem, None);

    // The message arrives with the sender that Home names, and is read.
    let sent = alice.send(&address(&bobs), "m-1").await;
    assert_eq!(
        (&sent["status"], &sent["data"]),
        (&json!("ok"), &json!({ "message_id": "m-1" }))
    );
    let received = bob.next(None).await;
    assert_eq!(
        (&received["kind"], &received["from"], &received["body"]),
        (&json!("received"), &json!(alice.id), &json!("Hello"))
    );
    assert_eq!(alice.next(None).await["kind"], "delivered");
    // Bob answers by number too: his Home asks Alice's.
    assert_eq!(bob.send(&address(&alices), "m-2").await["status"], "ok");

    for (to, code, why) in [
        (
            "elastos://messaging:1234-5687".to_string(),
            "rejected",
            "this number has a typing mistake",
        ),
        (
            format!("elastos://messaging:{}", bobs.digits()),
            "rejected",
            "a number is written in groups of four, like 1234-5678",
        ),
        (
            "elastos://messaging:1234-5678".to_string(),
            "rejected",
            NOBODY_YOU_KNOW.1,
        ),
        (
            format!("elastos://voicecall:{bobs}"),
            "rejected",
            OTHER_SERVICE.1,
        ),
        (format!("tel:{bobs}"), "rejected", NOT_A_CONTACT),
    ] {
        let refused = alice.send(&to, "m-3").await;
        assert_eq!(
            (refused["code"].as_str(), words(&refused)),
            (Some(code), why),
            "{to}"
        );
    }

    let whose = alice.numbers.whose_number(&alice.person, bobs.digits());
    let whose = whose.await.unwrap();
    assert_eq!((whose.name.as_deref(), whose.contact), (Some("Bob"), true));
    let person = |typed: &'static str| {
        let (numbers, data) = (alice.numbers.clone(), alice.data.clone());
        let me = alice.person.clone();
        async move {
            let found = numbers.person_of_number(&data, &me, typed).await;
            found.map(|found| found.map(|whose| whose.person))
        }
    };
    assert_eq!(person("did:key:z6Mk").await, None);
    assert_eq!(
        person("1234 5687").await,
        Some(Err("This number has a typing mistake."))
    );

    // Bob gives it back. Alice's Home keeps the book, so it knows at once.
    bob.give_back().await.unwrap();
    let view = bob.view();
    assert_eq!((view.number, view.resting), (None, vec![bobs.clone()]));
    let gone = alice.send(&address(&bobs), "m-4").await;
    assert_eq!(words(&gone), NOBODY_YOU_KNOW.1);
    // Bob's Home asks the book too, and used Alice's number a moment ago.
    alice.give_back().await.unwrap();
    let whose = bob.name_of(&alices.to_string()).await;
    assert_eq!(whose.unwrap_err(), "This number is not in use any more.");
    let gone = bob.send(&address(&alices), "m-7").await;
    assert_eq!(words(&gone), NOBODY_YOU_KNOW.1);
    let stolen = alice
        .numbers
        .take_number(&alice.person, 8, Some(bobs.clone()), None);
    assert_eq!(
        stolen.await.unwrap_err(),
        "This number belongs to somebody else."
    );
    bob.take_again(&bobs).await.unwrap();
    assert_eq!(alice.send(&address(&bobs), "m-5").await["status"], "ok");

    alice.switch("off");
    let off = alice.send(&address(&bobs), "m-6").await;
    assert_eq!(words(&off), NOT_A_CONTACT);
}

/// Bob's Profile and contacts on a new machine, as the recovery restores them.
async fn bob_on_a_new_device(
    root: &Path,
    pair: &DurableProfilePeerPair,
) -> (
    Home,
    // Both live as long as this Home: the service holds neither.
    (
        Arc<elastos_runtime::provider::ProviderRegistry>,
        crate::carrier::CarrierNode,
    ),
    SigningKey,
) {
    use crate::collaboration_contact_store as contacts;
    use crate::collaboration_profile_authority as profiles;
    let (old, new) = (root.join("b"), root.join("b2"));
    let bob = &pair.identity_b;
    let now = now_ts();
    let bundle = profiles::export_profile_authority_bundle_for_recovery(
        &old,
        &bob.principal_id,
        &bob.localhost_root,
    );
    let bundle = bundle.unwrap().unwrap();
    let state = contacts::export_contact_store_state_for_recovery(
        &old,
        &bob.principal_id,
        &bob.localhost_root,
    );
    let state = state.unwrap().unwrap();
    let id = bob.profile.document().profile_did.clone();

    let mut fresh =
        crate::collaboration_discovery_runtime::tests::durable_profile_identity_for_person(
            &new,
            "Bob",
            &bob.principal_id,
            now,
        );
    let restored = profiles::restore_profile_authority_bundle_for_recovery(
        &new,
        &bob.principal_id,
        &fresh.localhost_root,
        &bundle,
    );
    restored.unwrap();
    contacts::restore_contact_store_state_for_recovery(
        &new,
        &bob.principal_id,
        &fresh.localhost_root,
        &state,
        &id,
    )
    .unwrap();
    fresh.profile = profiles::update_profile_authority(
        &new,
        &bob.principal_id,
        &fresh.localhost_root,
        &fresh.proof_binding_id,
        "Bob",
        Some("bob"),
        now + 1,
    )
    .unwrap();
    assert_eq!(fresh.profile.document().profile_did, id);
    let (registry, service, store, node) = discovery_service_with_identity(
        &new,
        &pair.trusted,
        &fresh.device_key,
        vec![],
        &bob.principal_id,
        &fresh.localhost_root,
        fresh.profile.clone(),
    )
    .await;
    introduce(&pair._node_a, &node).await;
    let seed = hex::decode(bundle["profile_signing_seed_hex"].as_str().unwrap()).unwrap();
    let person_key = SigningKey::from_bytes(&seed.try_into().unwrap());
    let phone = Home::new(new, &fresh, &service, &store);
    (phone, (registry, node), person_key)
}

/// Falsifiers: let `recipient` keep the contact's device, and the message goes
/// to the old one; drop `went_to`, and `read` from the new one is not believed;
/// let `ring` call the first device only, or show no Profile; let
/// `newer_profile_names` compare the revisions alone, forget who signed, which
/// device is named, or the switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_follows_its_person_to_a_new_device_and_rings_every_one() {
    let root = tempfile::tempdir().unwrap();
    let (pair, alice, laptop) = alice_and_bob(root.path()).await;
    alice.switch("here");
    laptop.switch(&alice.device);
    let bobs = laptop.take().await;

    let (phone, _node, person_key) = bob_on_a_new_device(root.path(), &pair).await;
    phone.switch(&alice.device);
    // The same person gets the same number, and says where they are.
    assert_eq!(phone.take().await, bobs);
    // Alice's contacts still know the laptop only. The number knows better.
    let known = pair.store_a.snapshot().unwrap();
    let known = known.contacts()[0].remote_presence_device_did().to_string();
    assert_eq!(known, laptop.device);
    assert_eq!(alice.send(&address(&bobs), "m-1").await["status"], "ok");
    let event = phone.next(None).await;
    assert_eq!(event["message_id"], "m-1");
    let nothing = laptop.numbers.inner.app_inboxes.lock().unwrap().is_empty();
    assert!(nothing, "the old device got the message");

    // The phone's app is finished with it, and Alice's Home believes the phone.
    let read = |device: &str| {
        let notice =
            json!({"op": "app_read", "to": alice.id, "from": laptop.id, "message_id": "m-1"});
        alice.numbers.receive_app_read(notice, device)["status"].clone()
    };
    let stranger = elastos_identity::derive_did(&[7; 32]).1;
    assert_eq!(read(&stranger), "error");
    assert_eq!(read(&phone.device), "ok");

    // The laptop may not take the number back to itself.
    let problem = laptop.say_here().await.problem.unwrap();
    assert!(problem.contains("moved to a newer device"), "{problem}");

    // One Profile that names both devices: both say "here", and both ring.
    let revision = phone.numbers.context_for_principal(Some(&phone.person));
    let revision = revision.unwrap();
    let newest = revision.profile.document();
    let (revision, signed_at) = (newest.revision + 1, newest.updated_at + 1);
    let both = crate::collaboration_profile_authority::signed_profile_document_for_test(
        &person_key,
        "Bob",
        Some("bob"),
        revision,
        Some(&format!("sha256:{}", "0".repeat(64))),
        signed_at,
        vec![laptop.device.clone(), phone.device.clone()],
    )
    .unwrap();
    for home in [&laptop, &phone] {
        let ask = Ask::Here {
            number: bobs.clone(),
            until: now_ts() + 600,
            turn: 1,
        };
        let profile = json!(both.signed_envelope());
        let key = &Device(home.numbers.inner.signing_key.clone());
        let said = Said::new(key, profile, &laptop.id, "built-in", now_ts(), ask);
        alice.hand_in(&said).unwrap();
    }
    assert_eq!(alice.send(&address(&bobs), "m-2").await["status"], "ok");
    for (home, before) in [(&laptop, None), (&phone, event["loan"].as_u64())] {
        assert_eq!(home.next(before).await["message_id"], "m-2");
    }

    // Alice's contacts still name the laptop, and Bob answers from the phone.
    let contacts = pair.store_a.snapshot().unwrap();
    let known = contacts.contacts()[0].remote_presence_device_did();
    assert_eq!(known, laptop.device);
    let answered = phone.send(&alice.id, "m-3").await;
    assert_eq!(answered["status"], "ok", "{answered}");
    let mut event = alice.next(None).await;
    while event["kind"] == "delivered" || event["kind"] == "read" {
        event = alice.next(event["loan"].as_u64()).await;
    }
    assert_eq!(
        (&event["message_id"], &event["from"]),
        (&json!("m-3"), &json!(laptop.id))
    );

    // What Alice's Home takes of a device that her contacts do not name.
    let known = pair.store_a.accepted_profile(&laptop.id).unwrap().unwrap();
    let known = known.document();
    let before = format!("sha256:{}", "0".repeat(64));
    let signed = |key: &SigningKey, revision, at, device: &str| {
        let profile = crate::collaboration_profile_authority::signed_profile_document_for_test(
            key,
            "Bob",
            Some("bob"),
            revision,
            (revision > 1).then_some(before.as_str()),
            at,
            vec![device.to_string()],
        );
        json!(profile.unwrap().signed_envelope())
    };
    let deliver = |id: &str, profile: Value| {
        let delivery = json!({
            "op": APP_DELIVER_OP, "to": alice.id, "from": laptop.id, "message_id": id,
            "body": "Hello", "attachments": [], "profile": profile,
        });
        alice.numbers.receive_app_message(delivery, &phone.device)["status"].clone()
    };
    let (revision, at) = (known.revision, known.updated_at);
    let newer = signed(&person_key, revision, at + 1, &phone.device);
    assert_eq!(deliver("m-4", newer.clone()), "ok");
    let stranger_key = SigningKey::from_bytes(&[7; 32]);
    for (why, profile) in [
        ("no Profile", Value::Null),
        (
            "an older Profile",
            signed(&person_key, revision + 1, at - 1, &phone.device),
        ),
        (
            "another device",
            signed(&person_key, revision + 1, at + 1, &stranger),
        ),
        (
            "another person",
            signed(&stranger_key, revision + 1, at + 1, &phone.device),
        ),
    ] {
        assert_eq!(deliver("m-5", profile), "error", "{why}");
    }
    alice.switch("off");
    assert_eq!(deliver("m-6", newer), "error");
}
/// The book is asked each time, and nobody goes by what it said before.
/// Falsifiers: drop the look at the contact's Profile in `where_to`, and an old
/// answer leads to the device that the person left; let it send to the contact's
/// device when the book has none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_goes_out_by_an_answer_from_before_or_to_a_device_that_was_left() {
    let root = tempfile::tempdir().unwrap();
    let (pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let alices = alice.take().await;
    assert_eq!(bob.send(&address(&alices), "m-1").await["status"], "ok");
    let seen = bob.whose(&alices).await;
    assert_eq!(
        bob.may_ask(alices.digits(), Some(&seen.id)).await,
        Ok(alice.id.clone())
    );

    // Alice's Home keeps the book no more. What it signed is from before.
    alice.switch("off");
    let refused = bob.send(&address(&alices), "m-2").await;
    assert_eq!(
        (refused["code"].as_str(), words(&refused)),
        (Some("unreachable"), NOT_LOOKED_UP.1)
    );
    let not_now = "The number could not be looked up now.";
    for number in ["1234-5678", alices.digits()] {
        let whose = bob.numbers.whose_number(&bob.person, number).await;
        assert_eq!(whose.unwrap_err().words, not_now);
    }
    assert_eq!(
        bob.may_ask(alices.digits(), Some(&seen.id)).await,
        Err(not_now)
    );

    // The book may know a newer Profile than Bob's contacts, or an older one.
    let (context, _) = bob.at_desk();
    let found = |order, devices: &[&str]| Found {
        number: alices.clone(),
        person: alice.id.clone(),
        name: None,
        order,
        devices: devices.iter().map(|device| device.to_string()).collect(),
        until: now_ts() + 600,
        stand_in: true,
        turn: 1,
        passed: Vec::new(),
        offered: false,
    };
    let known = pair.store_b.accepted_profile(&alice.id).unwrap().unwrap();
    let (signed_at, revision) = (known.document().updated_at, known.document().revision);
    // A Recovery Kit goes on from an older revision, and is signed later.
    for (order, device) in [
        ((0, signed_at, revision + 1), "another device"),
        ((0, signed_at + 1, revision - 1), "another device"),
        // A key of hers that Bob's Home does not know yet is confirmed first.
        ((1, signed_at + 1, revision + 1), alice.device.as_str()),
        ((0, signed_at, revision - 1), alice.device.as_str()),
        ((0, signed_at - 1, revision + 1), alice.device.as_str()),
    ] {
        let found = found(order, &["another device"]);
        let recipient = where_to(&context, found, alice.device.clone());
        assert_eq!(recipient.ok().unwrap().devices, [device]);
    }
    let nowhere = where_to(&context, found((0, 0, 0), &[]), alice.device.clone());
    assert_eq!(nowhere.err(), Some(NOT_LOOKED_UP));
}

/// Falsifiers: count no misses; answer a line whose person nobody here accepted;
/// write over a book that cannot be read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_book_serves_only_accepted_people_and_is_not_written_over() {
    use crate::collaboration_profile_authority::signed_profile_document_for_test;
    let root = tempfile::tempdir().unwrap();
    let (pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    let bobs = {
        bob.switch(&alice.device);
        bob.take().await
    };
    let stranger = SigningKey::from_bytes(&[71; 32]);
    let device = SigningKey::from_bytes(&[72; 32]);
    let device_id = crate::crypto::encode_signing_key_did(&device);
    let profile =
        signed_profile_document_for_test(&stranger, "Eve", None, 1, None, 1, vec![device_id]);
    let profile = json!(profile.unwrap().signed_envelope());
    let eve = crate::crypto::encode_signing_key_did(&stranger);
    let find = |number: &ElastosNumber| Ask::Find {
        number: number.clone(),
    };
    for ask in [
        find(&bobs),
        Ask::Take {
            digits: 8,
            again: None,
            turn: 0,
        },
        Ask::Mine { number: None },
    ] {
        let said = Said::new(&device, profile.clone(), &eve, "built-in", now_ts(), ask);
        assert_eq!(alice.hand_in(&said), Err(Refused::NotAccepted));
    }

    // Bob tries numbers that nobody has. After some, his next hour is quiet.
    let bobs_profile = json!(pair.identity_b.profile.signed_envelope());
    let try_one = |number: &ElastosNumber| {
        let key = &Device(bob.numbers.inner.signing_key.clone());
        let profile = bobs_profile.clone();
        let said = Said::new(key, profile, &bob.id, "built-in", now_ts(), find(number));
        alice.hand_in(&said)
    };
    let nobodys = ElastosNumber::typed("1234-5678").unwrap();
    for _ in 0..MISSES {
        assert!(try_one(&bobs).is_ok());
        assert_eq!(try_one(&nobodys), Err(Refused::Unknown));
    }
    assert_eq!(try_one(&nobodys), Err(Refused::TooOften));
    assert_eq!(try_one(&bobs), Err(Refused::TooOften));

    let path = book_path(&alice.data, "built-in");
    let kept = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"{").unwrap();
    let taken = alice
        .numbers
        .take_number(&alice.person, 8, None, None)
        .await;
    assert_eq!(taken.unwrap_err(), "The number could not be looked up now.");
    assert_eq!(std::fs::read(&path).unwrap(), b"{");
    std::fs::write(&path, kept).unwrap();
    alice.take().await;
    for (value, on) in [("off", false), ("here", true)] {
        alice.switch(value);
        assert_eq!(alice.view().on, on);
    }
    std::fs::write(alice.data.join("config.toml"), "elastos_numbers = true").unwrap();
    assert_eq!(alice.view().problem.as_deref(), Some(BAD_SWITCH));
    // What she has is not known then. That is not "none".
    let unknown = Some(OwnNumber::default());
    let own_number = || {
        let now = Instant::now();
        alice
            .numbers
            .own_number(&alice.data, &alice.person, true, now)
    };
    assert_eq!((alice.view().unread, own_number()), (true, unknown));
    alice.switch("connection");
    let view = alice.view();
    assert_eq!(
        (view.problem.as_deref(), view.unread),
        (Some(NO_BOOK), true)
    );
    alice.switch("here");
    let nobody = alice.numbers.number_view(&alice.data, "nobody");
    assert_eq!(
        (nobody.problem.as_deref(), nobody.unread),
        (Some(NO_PROFILE), false)
    );
    assert!(NumberKeeper::read("yes").is_err());
}

/// A Home without the switch answers a question as it answers any call that it
/// does not know. Falsifier: register the call without looking at the switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_switch_no_question_of_another_home_is_answered() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    let mut answers = Vec::new();
    for op in [NUMBER_ASK_OP, "something_else"] {
        let request = json!({ "op": op });
        let call = bob
            .numbers
            .call_home(&alice.id, alice.device.clone(), op, &request);
        let refused = call.await.unwrap_err().to_string();
        answers.push(refused.replace(op, "this call"));
    }
    assert_eq!(answers[0], answers[1]);
    // Its other calls are answered as before.
    let message = json!({ "op": APP_DELIVER_OP });
    let call = bob
        .numbers
        .call_home(&alice.id, alice.device.clone(), APP_DELIVER_OP, &message);
    assert_eq!(call.await.unwrap()["code"], "rejected");
}

/// A book is saved under the name of its connection. That of the Direct line
/// inside the program is the one of the saved choice, and it signs no cards.
#[test]
fn each_connection_names_its_book() {
    let module = |name: &str, publisher: &str| InUseNow::Module {
        name: name.into(),
        publisher_did: publisher.into(),
    };
    let of = |name: &str, publisher: Option<&str>| Ok((name.into(), publisher.map(String::from)));
    assert_eq!(connection_of(InUseNow::Nothing), Err(NO_CONNECTION));
    assert_eq!(connection_of(InUseNow::BuiltIn), of("built-in", None));
    assert_eq!(
        connection_of(module(connection_module::OWN, "")),
        of("release:direct-line", None)
    );
    let approved = connection_of(module("line", "did:key:a"));
    assert_eq!(approved, of("did:key:a/line", Some("did:key:a")));
}

#[test]
fn an_own_number_is_known_after_an_undo() {
    let kept =
        json!({"schema": OWN_SCHEMA, "people": {"me": {"book": {"card": null, "resting": []}}}});
    let later = crate::home_secrets::of_a_later_version(&kept, &["", "/people/me/book"]);
    let own: Own = serde_json::from_value(later).unwrap();
    assert!(own.people["me"].contains_key("book"));
}

/// Bob's Home asks Alice's book, which somebody changes behind his back. The
/// cards in it are signed as before: a lying issuer has the key.
/// Falsifiers: leave `settle` out of `look_up`; let it write what `follows`
/// refuses; let `believe_number` take whatever the book says by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_that_suddenly_leads_elsewhere_is_not_believed_until_the_person_decides() {
    use crate::collaboration_profile_authority::signed_profile_document_for_test;
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let alices = alice.take().await;
    let to = address(&alices);
    assert_eq!(bob.send(&to, "m-1").await["status"], "ok");
    let before = bob.whose(&alices).await;
    assert_eq!(before.name.as_deref(), Some("Alice"));
    assert_eq!(before.id_end, end_of(&alice.id));

    let [eve, device] = [71, 72].map(|seed| SigningKey::from_bytes(&[seed; 32]));
    let device_id = crate::crypto::encode_signing_key_did(&device);
    let eves = signed_profile_document_for_test(&eve, "Alice.", None, 1, None, 1, vec![device_id]);
    let eves = json!(eves.unwrap().signed_envelope());
    let eve_id = crate::crypto::encode_signing_key_did(&eve);
    let path = book_path(&alice.data, "built-in");
    let honest = std::fs::read(&path).unwrap();
    let give_away = |person: &str, turn: u64| {
        let mut book: Value = serde_json::from_slice(&honest).unwrap();
        let entry = &mut book["numbers"][alices.to_string()];
        let ask = Ask::Here {
            number: alices.clone(),
            until: now_ts() + 600,
            turn,
        };
        let said = Said::new(&device, eves.clone(), &eve_id, "built-in", now_ts(), ask);
        let word = json!({ "at": now_ts(), "until": now_ts() + 600, "said": said });
        entry["person"] = json!(person);
        entry["turn"] = json!(turn);
        entry["here"] = json!({ said.device(): word });
        std::fs::write(&path, serde_json::to_vec(&book).unwrap()).unwrap();
    };
    give_away(&eve_id, 2);
    let refused = bob.send(&to, "m-2").await;
    assert_eq!(words(&refused), LEADS_ELSEWHERE.1);
    let whose = bob.numbers.whose_number(&bob.person, alices.digits()).await;
    let changed = whose.unwrap_err().changed.expect("what changed");
    assert_eq!(
        (changed.before.as_deref(), changed.name.as_deref()),
        (Some("Alice"), Some("Alice."))
    );
    assert_eq!(changed.id_end, end_of(&eve_id));
    // People does not lead a request to her either.
    let typed = alices.to_string();
    let asked = bob.numbers.person_of_number(&bob.data, &bob.person, &typed);
    let asked = asked.await.unwrap().unwrap_err();
    assert_eq!(asked, told(Refused::Changed));

    // He decides for the one he saw. By then the book says a third one.
    let mallory = elastos_identity::derive_did(&[9; 32]).1;
    give_away(&mallory, 3);
    let choose = |id: &str| {
        let (numbers, me, id) = (bob.numbers.clone(), bob.person.clone(), id.to_string());
        let alices = alices.clone();
        async move { numbers.believe_number(&me, &alices, &id).await }
    };
    assert!(choose(&changed.id).await.unwrap_err().changed.is_some());
    give_away(&eve_id, 4);
    let chosen = choose(&changed.id).await.unwrap();
    assert_eq!(
        (chosen.name.as_deref(), chosen.contact),
        (Some("Alice."), false)
    );
    assert_eq!(
        bob.name_of(&typed).await.unwrap().as_deref(),
        Some("Alice.")
    );

    // He saw Alice before that. A request to her does not go to Eve.
    let elsewhere = "This number has changed since. Look again.";
    assert_eq!(bob.may_ask(&typed, Some(&before.id)).await, Err(elsewhere));
    let first = "Look first who has this number.";
    assert_eq!(bob.may_ask(&typed, None).await, Err(first));
    assert_eq!(
        bob.may_ask(&typed, Some(&chosen.id)).await,
        Ok(eve_id.clone())
    );
    // She is no contact of his, whoever had the number before.
    let refused = bob.send(&to, "m-3").await;
    assert_eq!(words(&refused), NOBODY_YOU_KNOW.1);

    // The book of yesterday comes back. Its cards are good, and older.
    std::fs::write(&path, &honest).unwrap();
    let older = bob.name_of(&typed).await.unwrap_err();
    assert_eq!(older, told(Refused::Older));
    let yes_to_an_old_card = choose(&before.id).await;
    assert_eq!(yes_to_an_old_card.unwrap_err().words, told(Refused::Older));
    // What is known of numbers is never written over when it cannot be read.
    let known = folder(&bob.data).join("known.json");
    std::fs::write(&known, b"{").unwrap();
    let whose = bob.name_of(&typed).await.unwrap_err();
    assert_eq!(whose, told(Refused::NoAnswer));
    assert_eq!(std::fs::read(&known).unwrap(), b"{");
}

/// Bob passes his number on to Alice, from one Home to the other. Falsifiers:
/// let `take_number` send no turn for an offer; let `take_over` keep a card that
/// its owner passed on, or drop one that the book has forgotten.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_passes_their_number_on_to_a_contact() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let bobs = bob.take().await;
    assert_eq!(alice.send(&address(&bobs), "m-1").await["status"], "ok");

    let view = bob.view();
    let [to] = &view.contacts[..] else {
        panic!("{view:?}");
    };
    assert_eq!(to.name, "Alice");
    assert!(!to.id.contains("did:"), "an address in the page");
    let offer = |to: Option<&str>| {
        let (numbers, me) = (bob.numbers.clone(), bob.person.clone());
        let to = to.map(str::to_string);
        let number = bobs.clone();
        async move { numbers.offer_number(&me, &number, to.as_deref()).await }
    };
    let nobody = "This person is not one of your contacts any more.";
    assert_eq!(offer(Some("somebody")).await, Err(nobody));
    offer(Some(&to.id)).await.unwrap();
    assert_eq!(bob.view().offered_to.as_ref(), Some(to));
    let offers = alice.look_again().await.offers;
    assert_eq!(offers.len(), 1);
    assert_eq!(
        (&offers[0].number, offers[0].name.as_deref()),
        (&bobs, Some("Bob"))
    );
    // It is still his, and he can think again.
    assert_eq!(alice.send(&address(&bobs), "m-2").await["status"], "ok");
    offer(None).await.unwrap();
    assert_eq!(bob.view().offered_to, None);
    // She still sees the offer. Then she names nobody.
    assert_eq!(alice.take_again(&bobs).await, Err(told(Refused::Older)));
    assert!(alice.view().offers.is_empty());
    assert_eq!(alice.take_again(&bobs).await, Err(told(Refused::NotYours)));

    offer(Some(&to.id)).await.unwrap();
    let offer_of = alice.look_again().await.offers.remove(0).from;
    // It is Bob's offer that she takes, and no one else's.
    let from = |from: String| {
        let (numbers, me) = (alice.numbers.clone(), alice.person.clone());
        let again = Some(bobs.clone());
        async move { numbers.take_number(&me, 8, again, Some(&from)).await }
    };
    assert_eq!(from("somebody".into()).await, Err(told(Refused::Older)));
    from(offer_of.unwrap()).await.unwrap();
    let view = alice.view();
    assert_eq!((view.number.as_ref(), view.offers.len()), (Some(&bobs), 0));
    // Bob's Home hears of it when it says that he is here.
    let view = bob.say_here().await;
    assert_eq!((view.number, view.problem), (None, None));
    assert!(view.resting.is_empty());
    // He knew the number as his own, and believes it is hers by his own word.
    let whose = bob.name_of(&bobs.to_string()).await;
    assert_eq!(whose.unwrap().as_deref(), Some("Alice"));
    assert_eq!(bob.send(&address(&bobs), "m-3").await["status"], "ok");
}

/// Alice takes Bob's number and gives it back before his Home hears of either.
/// Falsifier: let the book tell him nothing of his own word.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_is_free_of_a_number_that_they_passed_on_whatever_became_of_it() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let first = bob.take().await;
    bob.offer(true).await;
    let own = own_path(&bob.data);
    let before = std::fs::read(&own).unwrap();
    alice.look_again().await;
    alice.take_again(&first).await.unwrap();
    alice.give_back().await.unwrap();
    for look in ["System", "here"] {
        std::fs::write(&own, &before).unwrap();
        let view = match look {
            "System" => bob.look_again().await,
            _ => bob.say_here().await,
        };
        assert_eq!((view.number, view.problem), (None, None), "{look}");
        assert!(view.resting.is_empty(), "it is hers, {look}");
    }
    assert_ne!(bob.take().await, first);
}

/// Bob's number goes to Alice and comes back to him. The word that he gave it
/// away with is in the book for ever. Falsifier: let `take_over` count a word
/// that is older than what this device knows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_that_came_back_is_not_lost_by_an_older_word() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let number = bob.take().await;
    bob.offer(true).await;
    alice.look_again().await;
    alice.take_again(&number).await.unwrap();
    let book = book_path(&alice.data, "built-in");
    let hers = std::fs::read(&book).unwrap();
    alice.offer(true).await;
    assert_eq!(bob.look_again().await.number, None);
    bob.take_again(&number).await.unwrap();
    // The book is put back to when it was hers.
    std::fs::write(&book, &hers).unwrap();
    assert_eq!(bob.look_again().await.number, Some(number));
}
/// Whatever a person does with their number in several windows happens one after
/// the other, from the question until what the book answered is kept. So no answer
/// can come late. Falsifiers: let any of the five go without `alone`; drop its
/// guard before the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_that_a_person_does_with_their_number_overtakes_another_thing() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let (own, book) = (own_path(&bob.data), book_path(&alice.data, "built-in"));
    let number = bob.take().await;
    let to = bob.view().contacts[0].id.clone();
    for what in ["look", "here", "offer", "give back", "take"] {
        let (numbers, me) = (bob.numbers.clone(), bob.person.clone());
        let (number, to) = (number.clone(), to.clone());
        let does = async move {
            match what {
                "look" => numbers.look_again(&me).await,
                "here" => {
                    numbers.number_memory().own.clear();
                    numbers.say_where_people_are().await;
                }
                "offer" => numbers.offer_number(&me, &number, Some(&to)).await.unwrap(),
                "give back" => assert!(numbers.give_number_back(&me, &number).await.unwrap()),
                _ => numbers.take_number(&me, 8, None, None).await.unwrap(),
            }
        };
        // Something else goes on: nothing is asked and nothing is written.
        let before = [&own, &book].map(|path| std::fs::read(path).unwrap());
        let one = bob.numbers.alone(&bob.person).await.unwrap();
        let does = tokio::spawn(does);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!does.is_finished(), "{what} does not wait");
        let now = [&own, &book].map(|path| std::fs::read(path).unwrap());
        assert!(now == before, "{what} did something meanwhile");

        // The book cannot answer while `held` is. Until then nothing else begins.
        let held = alice.numbers.inner.contexts.lock().unwrap();
        drop(one);
        let free = || {
            let one = bob.numbers.number_memory().alone[&bob.person].clone();
            let free = one.try_lock().is_ok();
            free
        };
        std::thread::sleep(Duration::from_millis(300));
        let busy = (0..5).all(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !free()
        });
        drop(held);
        does.await.unwrap();
        assert!(busy && free(), "{what} lets something else in");
    }
    let view = bob.view();
    assert_eq!((view.number.is_some(), view.offered_to), (true, None));
}

/// The card of a number does not say to whom it is offered. Falsifiers: do not
/// look after the book gave one; let `look_at_own` keep something without an
/// answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_is_kept_with_what_the_book_knows_of_it_or_not_at_all() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let (own, book) = (own_path(&bob.data), book_path(&alice.data, "built-in"));
    let offered = || bob.view().offered_to.map(|to| to.name);
    let number = bob.take().await;

    // A book of the first version counted no turns. The offer is the first one,
    // as a new number would be.
    let mut old: Value = serde_json::from_slice(&std::fs::read(&book).unwrap()).unwrap();
    let entry = old["numbers"][number.to_string()].as_object_mut().unwrap();
    assert!(entry.remove("turn").is_some());
    std::fs::write(&book, serde_json::to_vec(&old).unwrap()).unwrap();
    std::fs::remove_file(&own).unwrap();
    assert_eq!(bob.take().await, number);
    bob.offer(true).await;
    std::fs::remove_file(&own).unwrap();
    assert_eq!(bob.take().await, number);
    assert_eq!(offered().as_deref(), Some("Alice"));

    // The keeper falls silent after it gave the number.
    std::fs::remove_file(&own).unwrap();
    let (context, desk) = bob.at_desk();
    let take = Ask::Take {
        digits: 8,
        again: None,
        turn: 0,
    };
    let given = bob.numbers.ask_book(&context, &desk, take, ASK_WAIT).await;
    let (_, card) = card_in(&context, &desk, given.unwrap(), None).unwrap();
    alice.switch("off");
    let looked = bob.numbers.look_at_own(&context, &desk, Some(&card)).await;
    assert_eq!(looked, Err(Refused::NoAnswer));
    let view = bob.view();
    assert_eq!((view.number, view.problem.is_some()), (None, true));
    assert!(bob.list() == Mine::default(), "nothing is half known");
    alice.switch("here");
    assert_eq!(bob.take().await, number);
    assert_eq!(offered().as_deref(), Some("Alice"));
}
/// His other device gave the number back, and this one still shows it. Falsifier:
/// tell him of an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_that_another_device_gave_back_is_given_back() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let number = bob.take().await;
    let own = own_path(&bob.data);
    let device = std::fs::read(&own).unwrap();
    assert_eq!(bob.give_back().await, Ok(true));
    std::fs::write(&own, &device).unwrap();
    assert_eq!(bob.give_back().await, Ok(true));
    let view = bob.view();
    assert_eq!((view.number, view.resting), (None, vec![number]));
}

/// A number, its turn and who may take it are one thing. Falsifiers: let
/// `offer_number` keep no offer; let `take_over` leave the offer of another number;
/// do not look after a number that was in use already; add one to the last turn
/// there is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_offer_is_kept_with_its_number_and_never_without() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let (own, book) = (own_path(&bob.data), book_path(&alice.data, "built-in"));
    let first = bob.take().await;
    for (really, turn) in [(true, 2), (false, 3)] {
        bob.offer(really).await;
        let (_, desk) = bob.at_desk();
        let card = bob.numbers.own_card(&bob.data, &desk, &bob.id);
        assert_eq!(card.unwrap().unwrap().turn, turn);
        assert_eq!(bob.list().offered_to.is_some(), really);
    }

    // His other device has a number and offers it. This one hears of both.
    bob.offer(true).await;
    std::fs::remove_file(&own).unwrap();
    assert_eq!(bob.take().await, first);
    let offered_to = bob.view().offered_to.map(|to| to.name);
    assert_eq!(offered_to.as_deref(), Some("Alice"));

    // The book is put back to before he had the number that he offers.
    bob.give_back().await.unwrap();
    let copy = std::fs::read(&book).unwrap();
    bob.take().await;
    bob.offer(true).await;
    std::fs::write(&book, &copy).unwrap();
    bob.take_again(&first).await.unwrap();
    let view = bob.view();
    assert_eq!(view.number.as_ref(), Some(&first));
    assert!(view.offered_to.is_none(), "that was for another number");

    // A keeper who writes the last turn there is.
    let mut last: Value = serde_json::from_slice(&copy).unwrap();
    last["numbers"][first.to_string()]["turn"] = json!(u64::MAX);
    last["numbers"][first.to_string()]["given_back"] = json!(false);
    std::fs::write(&book, serde_json::to_vec(&last).unwrap()).unwrap();
    assert_eq!(bob.look_again().await.number.as_ref(), Some(&first));
    bob.give_back().await.unwrap();
    let view = bob.view();
    assert_eq!((view.number, view.resting), (None, vec![first.clone()]));
    assert_eq!(bob.list().turn(&first), u64::MAX);
}

/// Bob has two devices. Each has its own list, and `own.json` stands in for the
/// device that did not hear of the last changes. Falsifiers: compare the turns
/// of two numbers in `take_over`; keep nothing of an offer there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_learns_that_another_one_took_a_new_number() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let own = own_path(&bob.data);
    let first = bob.take().await;
    let device = std::fs::read(&own).unwrap();
    bob.offer(true).await;
    std::fs::write(&own, &device).unwrap();
    let offered_to = bob.look_again().await.offered_to;
    assert_eq!(offered_to.map(|to| to.name).as_deref(), Some("Alice"));
    let device = std::fs::read(&own).unwrap();
    alice.look_again().await;
    alice.take_again(&first).await.unwrap();
    assert_eq!(bob.look_again().await.number, None);
    let second = bob.take().await;
    std::fs::write(&own, &device).unwrap();
    let view = bob.look_again().await;
    assert_eq!(view.number.as_ref(), Some(&second), "the first is hers");
    let key = (bob.id.clone(), bob.at_desk().1.book());
    let here = bob.numbers.number_memory().own[&key].here.is_some();
    assert!(!here, "nobody said \"here\" with the second one");
    assert!(view.resting.is_empty() && view.offered_to.is_none());

    // The second one goes through more changes than the third, and rests.
    bob.offer(true).await;
    bob.offer(false).await;
    let device = std::fs::read(&own).unwrap();
    bob.give_back().await.unwrap();
    let third = bob.take().await;
    std::fs::write(&own, &device).unwrap();
    let view = bob.look_again().await;
    assert_eq!((view.number, view.resting), (Some(third), vec![second]));
}

/// The book is put back from a copy, and knows less than Bob's device or
/// something else. Falsifiers: drop the look at the others in `own` of the
/// book; look at nothing after `HasNumber`; let the number before go; tell him of an error for ever when
/// he gives a number back that the book does not have in use for him; let one
/// rest that the book has for nobody or for somebody else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_is_stuck_with_a_number_that_the_book_has_not_in_use_for_them() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let (own, book) = (own_path(&bob.data), book_path(&alice.data, "built-in"));
    let first = bob.take().await;
    bob.give_back().await.unwrap();
    let copy = std::fs::read(&book).unwrap();
    bob.take_again(&first).await.unwrap();
    let device = std::fs::read(&own).unwrap();
    // The copy, in which the first rests. His other device takes a second one.
    std::fs::write(&book, &copy).unwrap();
    std::fs::remove_file(&own).unwrap();
    let second = bob.take().await;
    std::fs::write(&own, &device).unwrap();
    let view = bob.say_here().await;
    assert_eq!(
        (view.number.as_ref(), &view.resting[..], view.problem),
        (Some(&second), std::slice::from_ref(&first), None)
    );
    let gone = alice.name_of(&first.to_string()).await;
    assert_eq!(gone.unwrap_err(), told(Refused::GivenBack));

    // This device changed back to the first one, and the copy does not know.
    let copy = std::fs::read(&book).unwrap();
    bob.give_back().await.unwrap();
    bob.take_again(&first).await.unwrap();
    std::fs::write(&book, &copy).unwrap();
    let view = bob.say_here().await;
    assert_eq!(view.number.as_ref(), Some(&first), "his later choice stays");
    assert!(view.problem.is_some(), "and nobody finds him by it");
    bob.give_back().await.unwrap();
    let view = bob.view();
    assert_eq!((view.number, view.resting.len()), (None, 2));
    assert_eq!(bob.take().await, second);

    // The book knows none of his numbers.
    let mut empty: Value = serde_json::from_slice(&copy).unwrap();
    empty["numbers"] = json!({});
    std::fs::write(&book, serde_json::to_vec(&empty).unwrap()).unwrap();
    assert_eq!(bob.give_back().await, Ok(false), "it does not rest");
    let view = bob.view();
    assert_eq!((view.number, &view.resting), (None, &vec![first.clone()]));
    let nobody = Err(told(Refused::Unknown));
    assert_eq!(bob.take_again(&first).await, nobody);
    assert!(bob.view().resting.is_empty(), "nobody can take it again");
    let last = bob.take().await;

    // Alice took this one after the copy was made. It is Bob's again.
    bob.offer(true).await;
    let copy = std::fs::read(&book).unwrap();
    alice.look_again().await;
    alice.take_again(&last).await.unwrap();
    let own = own_path(&alice.data);
    let device = std::fs::read(&own).unwrap();
    std::fs::write(&book, &copy).unwrap();
    assert_eq!(alice.look_again().await.number.as_ref(), Some(&last));
    assert_eq!(alice.give_back().await, Err(told(Refused::NotYours)));
    let view = alice.view();
    assert_eq!((view.number, view.resting.len()), (None, 0));

    // Her other device takes a new one before this one hears that it is his.
    let hers = alice.take().await;
    std::fs::write(&own, &device).unwrap();
    let view = alice.look_again().await;
    assert_eq!((view.number, view.resting), (Some(hers), vec![]));
}
/// Alice looks Bob up while he is at his laptop, and then he moves. Falsifiers: let
/// `shown_as` name no device; let `settle` take an older Profile for where he is,
/// or look only at those that came by the same number; let `contact_by_number` not
/// ask where he is, or not whether a command gets there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_answer_leads_back_to_the_device_that_a_person_left() {
    let root = tempfile::tempdir().unwrap();
    let (pair, alice, laptop) = alice_and_bob(root.path()).await;
    alice.switch("here");
    laptop.switch(&alice.device);
    let number = laptop.take().await;
    let seen = alice.whose(&number).await;
    let book = book_path(&alice.data, "built-in");
    let copy = std::fs::read(&book).unwrap();
    let there = alice.look_up(&number).await.unwrap().devices;
    assert_eq!(there, std::slice::from_ref(&laptop.device));
    // For a command or a right that an app asks for by the number.
    let (context, _) = alice.at_desk();
    let called = number.to_string();
    let commands = || {
        let direct = &alice.numbers;
        direct.contact_by_number(&context, "caller", &called, ASK_WAIT)
    };
    assert_eq!(commands().await, Ok(Some(laptop.id.clone())));

    let (phone, _node, _key) = bob_on_a_new_device(root.path(), &pair).await;
    phone.switch(&alice.device);
    assert_eq!(phone.take().await, number);
    let older = Err("This number has changed since. Look again.");
    let typed = number.digits();
    assert_eq!(alice.may_ask(typed, Some(&seen.id)).await, older);
    let now = alice.whose(&number).await.id;
    let asked = alice.may_ask(typed, Some(&now)).await;
    assert_eq!(asked, Ok(laptop.id.clone()));
    // A command would still go to the laptop, which her contacts name.
    assert_eq!(commands().await, Err(NOT_THERE));

    // An older book comes back, one without any device, or none at all. Alice's
    // contacts still name the laptop, and nothing goes there.
    let honest = std::fs::read(&book).unwrap();
    let mut nowhere: Value = serde_json::from_slice(&honest).unwrap();
    nowhere["numbers"][number.to_string()]["here"] = json!({});
    let nowhere = serde_json::to_vec(&nowhere).unwrap();
    let unsaid = told(Refused::Unsaid);
    let not_now = told(Refused::NoAnswer);
    for (book_now, why) in [
        (&copy, unsaid),
        (&nowhere, unsaid),
        (&b"{".to_vec(), not_now),
    ] {
        std::fs::write(&book, book_now).unwrap();
        let sent = alice.send(&address(&number), "m-1").await;
        assert_eq!(words(&sent), NOT_LOOKED_UP.1, "{why}");
        assert_eq!(commands().await, Err(NOT_LOOKED_UP), "{why}");
        assert_eq!(alice.may_ask(typed, Some(&now)).await, Err(why));
    }

    // She knows the phone by another number only.
    std::fs::write(&book, &honest).unwrap();
    std::fs::remove_file(folder(&alice.data).join("known.json")).unwrap();
    phone.give_back().await.unwrap();
    let other = phone.take().await;
    assert!(alice.look_up(&other).await.is_ok());
    std::fs::write(&book, &copy).unwrap();
    let sent = alice.send(&address(&number), "m-2").await;
    assert_eq!(words(&sent), NOT_LOOKED_UP.1);
    assert_eq!(commands().await, Err(NOT_LOOKED_UP));
}
/// Bob knows Alice's number, and learns that it went on. Falsifiers: remember an
/// answer for when the book is silent; let `settle` take an older card.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_that_nobody_answered_brings_no_earlier_owner_back() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let first = alice.take().await;
    let early = bob.look_up(&first).await.unwrap();
    let seen = bob.whose(&first).await.id;
    alice.offer(true).await;
    bob.look_again().await;
    bob.take_again(&first).await.unwrap();
    let (context, desk) = bob.at_desk();
    assert_eq!(bob.look_up(&first).await.unwrap().person, bob.id);
    let late = bob.numbers.settle(&context, &desk, early, false);
    assert_eq!(late, Err(Refused::Older));

    // She gives another one back. Then nobody answers any more.
    let second = alice.take().await;
    let hers = bob.whose(&second).await.id;
    alice.give_back().await.unwrap();
    assert_eq!(bob.look_up(&second).await, Err(Refused::GivenBack));
    alice.switch("off");
    for (number, saw) in [(&first, &seen), (&second, &hers)] {
        assert_eq!(bob.look_up(number).await, Err(Refused::NoAnswer));
        let asked = bob.may_ask(number.digits(), Some(saw)).await;
        assert_eq!(asked, Err(told(Refused::NoAnswer)));
        let sent = bob.send(&address(number), "m-1").await;
        assert_eq!(words(&sent), NOT_LOOKED_UP.1);
    }
}

/// Two windows of System show the same number, and one of them gets another one.
/// Falsifier: let `number_in_use` not compare.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_shows_an_older_number_gives_no_other_one_away() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let old = bob.take().await;
    bob.give_back().await.unwrap();
    let now = bob.take().await;
    assert_ne!(now, old);
    let to = bob.view().contacts[0].id.clone();
    let older = Err(told(Refused::Older));
    for to in [Some(to.as_str()), None] {
        let offered = bob.numbers.offer_number(&bob.person, &old, to).await;
        assert_eq!(offered, older);
    }
    let given = bob.numbers.give_number_back(&bob.person, &old).await;
    assert_eq!(given.map(drop), older);
    let view = bob.look_again().await;
    assert_eq!((view.number, view.offered_to), (Some(now), None));
    assert!(alice.look_again().await.offers.is_empty());
}

// Count the actual read paths, including work on a blocking thread. Each test
// has its own Home, so another test cannot change its count.
type Reads = BTreeMap<&'static str, usize>;
static READS: Mutex<BTreeMap<PathBuf, Reads>> = Mutex::new(BTreeMap::new());

fn start_counting_reads(data: &Path) {
    READS.lock().unwrap().insert(data.to_owned(), Reads::new());
}

pub(crate) fn count_read(data: &Path, file: &'static str) {
    if let Some(counts) = READS.lock().unwrap().get_mut(data) {
        *counts.entry(file).or_default() += 1;
    }
}

async fn poll(
    home: &Home,
    page: &CollaborationDirectMessageService,
    now: Instant,
) -> Option<(OwnNumber, bool)> {
    page.number_news(&home.data, &home.id, now).await
}

#[tokio::test]
async fn ten_unchanged_people_polls_read_nothing() {
    let root = tempfile::tempdir().unwrap();
    let home = person_in(root.path()).await;
    home.switch("here");
    home.try_to_take().await.unwrap();
    let number = home.built_in_number().unwrap();
    let page = home.numbers.clone();
    let now = Instant::now();

    let counts = || READS.lock().unwrap().remove(&home.data).unwrap();
    start_counting_reads(&home.data);
    home.at_desk();
    read_own(&home.data).unwrap();
    let one = Reads::from([("config", 1), ("context", 1), ("own", 1)]);
    assert_eq!(counts(), one);

    start_counting_reads(&home.data);
    let before = crate::auth::reads::AUTH_LOOKUPS.get();
    for second in 1..=10 {
        let at = now + Duration::from_secs(second);
        let (own, due) = poll(&home, &page, at).await.unwrap();
        assert!(own.known && !due);
        assert_eq!(own.number, Some(number.to_string()));
    }
    assert_eq!(counts(), Reads::new());
    assert_eq!(crate::auth::reads::AUTH_LOOKUPS.get(), before);
}

#[tokio::test]
async fn people_polls_share_a_linked_home_and_refresh_once_after_finish() {
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().canonicalize().unwrap().join("homes");
    std::fs::create_dir(&parent).unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&parent, &link).unwrap();
    let direct = root.path().join("direct");
    std::os::unix::fs::symlink(parent.join("b"), &direct).unwrap();
    // Either startup or the gateway can have resolved the link.
    for (store, gateway) in [
        (parent.join("a"), link.join("a")),
        (direct, parent.join("b")),
    ] {
        let home = person_with_store(&gateway, &store).await;
        home.switch("here");
        let number = home.take().await;
        let page = home.numbers.clone();
        let now = Instant::now();
        let expected = OwnNumber {
            known: true,
            number: Some(number.to_string()),
        };
        assert_eq!(poll(&home, &page, now).await.unwrap().0, expected);

        home.at_desk();
        start_counting_reads(&home.data);
        assert_eq!(poll(&home, &page, now).await.unwrap().0, expected);
        assert!(READS.lock().unwrap()[&home.data].is_empty());

        let version = connection_module::number_book_version(&home.data);
        connection_module::finish(&store).await;
        assert!(version.upgrade().is_none());
        for page in [&home.numbers, &page] {
            assert_eq!(poll(&home, page, now).await.unwrap().0, expected);
        }
        let reads = READS.lock().unwrap().remove(&home.data).unwrap();
        assert_eq!(reads, Reads::from([("config", 1)]));
    }
}

#[tokio::test]
async fn every_page_sees_a_new_number_on_the_next_poll() {
    let root = tempfile::tempdir().unwrap();
    let home = person_in(root.path()).await;
    home.switch("here");
    home.numbers.look_again(&home.person).await;
    let pages = [home.numbers.clone(), home.numbers.clone()];
    let now = Instant::now();
    for page in &pages {
        let (own, due) = poll(&home, page, now).await.unwrap();
        assert!(own.known && own.number.is_none() && !due);
    }
    home.try_to_take().await.unwrap();
    let number = home.built_in_number().unwrap();
    for page in &pages {
        let (own, due) = poll(&home, page, now).await.unwrap();
        assert!(own.known && !due);
        assert_eq!(own.number, Some(number.to_string()));
        let other = page.number_news(&home.data, "another profile", now).await;
        assert_eq!(other, None);
    }
    home.switch("off");
    for page in &pages {
        assert_eq!(poll(&home, page, now).await, None);
    }
    home.switch("here");
    for page in &pages {
        let (own, _) = poll(&home, page, now).await.unwrap();
        assert_eq!(own.number, Some(number.to_string()));
    }
    home.numbers
        .give_number_back(&home.person, &number)
        .await
        .unwrap();
    for page in &pages {
        let (own, _) = poll(&home, page, now).await.unwrap();
        assert_eq!(own, OwnNumber::default());
    }
}

/// People shows a person their number. Falsifiers: do not ask the book in
/// `own_number`; show what is older than `OWN_HOLDS`; show what only this device
/// has; say that there is none while Home does not know.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn people_shows_no_number_that_somebody_else_has_by_now() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    let at = |opened, now| {
        let numbers = &bob.numbers;
        numbers.own_number(&bob.data, &bob.person, opened, now)
    };
    let own = |opened| at(opened, Instant::now());
    assert_eq!(own(true), None);
    alice.switch("here");
    bob.switch(&alice.device);
    let shows = |number: Option<&ElastosNumber>| {
        Some(OwnNumber {
            number: number.map(ElastosNumber::to_string),
            known: true,
        })
    };
    let unknown = Some(OwnNumber::default());
    let becomes = async |wanted: &Option<OwnNumber>| {
        for _ in 0..500 {
            if own(false) == *wanted {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    };
    assert_eq!(own(true), unknown, "nobody asked yet");
    assert!(becomes(&shows(None)).await);
    let number = bob.take().await;
    assert_eq!(own(false), shows(Some(&number)));

    // An open People hears by the news that it is time to ask, and the news ask
    // nobody themselves.
    let news = |after| poll(&bob, &bob.numbers, Instant::now() + after);
    let mine = shows(Some(&number)).unwrap();
    assert_eq!(news(OWN_AGAIN).await, Some((mine, true)));
    assert_eq!(news(OWN_HOLDS).await, Some((OwnNumber::default(), true)));
    let mine = shows(Some(&number)).unwrap();
    assert_eq!(news(Duration::ZERO).await, Some((mine, false)));

    // Alice takes it, and Bob opens People a while later.
    bob.offer(true).await;
    alice.look_again().await;
    alice.take_again(&number).await.unwrap();
    let later = || Instant::now() + OWN_HOLDS;
    assert_eq!(at(true, later()), unknown);
    assert!(becomes(&shows(None)).await);
    // It is asked once, and not at each look of the page.
    let asked = || {
        let memory = bob.numbers.number_memory();
        let heard = memory.own.values().next().unwrap();
        heard.asked
    };
    let before = asked();
    assert!((0..20).all(|_| own(true) == shows(None)));
    assert_eq!(asked(), before);

    // The book is put back from a copy, and does not have the one that he has.
    let book = book_path(&alice.data, "built-in");
    let copy = std::fs::read(&book).unwrap();
    let number = bob.take().await;
    assert_eq!(own(false), shows(Some(&number)));
    let honest = std::fs::read(&book).unwrap();
    std::fs::write(&book, &copy).unwrap();
    assert_eq!(bob.look_again().await.number.as_ref(), Some(&number));
    assert_eq!(own(false), unknown, "nobody finds him by it");
    std::fs::write(&book, &honest).unwrap();
    bob.look_again().await;
    assert_eq!(own(false), shows(Some(&number)));

    // Whoever keeps the numbers is silent. Then nobody can say that it is his.
    alice.switch("off");
    bob.look_again().await;
    assert_eq!(at(true, later()), unknown);
}

/// Falsifiers: say that there is no number when `own.json` cannot be read; let
/// `take_over` believe a book that knows less; say nothing while it is silent, or
/// only that nobody finds this device.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_never_takes_what_it_cannot_see_for_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (_pair, alice, bob) = alice_and_bob(root.path()).await;
    alice.switch("here");
    bob.switch(&alice.device);
    let bobs = bob.take().await;
    let own = own_path(&bob.data);
    let kept = std::fs::read(&own).unwrap();

    std::fs::write(&own, b"{").unwrap();
    let view = bob.view();
    assert!(view.on && view.unread && view.problem.is_some());
    assert_eq!(std::fs::read(&own).unwrap(), b"{");
    assert!(bob.try_to_take().await.is_err());
    std::fs::write(&own, &kept).unwrap();

    // The book is put back from a copy in which Bob has no number yet.
    let path = book_path(&alice.data, "built-in");
    let book = std::fs::read(&path).unwrap();
    let mut empty: Value = serde_json::from_slice(&book).unwrap();
    empty["numbers"] = json!({});
    std::fs::write(&path, serde_json::to_vec(&empty).unwrap()).unwrap();
    assert_eq!(bob.look_again().await.number.as_ref(), Some(&bobs));
    std::fs::write(&path, &book).unwrap();

    // The keeper is away. What Home knew stays, and is told as that.
    alice.switch("off");
    let view = bob.look_again().await;
    assert_eq!(view.number.as_ref(), Some(&bobs));
    let silent = "Whoever keeps the numbers does not answer now. This is what your Home knew last.";
    assert_eq!(view.problem.as_deref(), Some(silent));
    // It says from when that is.
    assert!(view.known_at.is_some_and(|at| at.abs_diff(now_ts()) < 60));
    // Then the device cannot say "here" either. The time is still beside its words.
    let view = bob.say_here().await;
    let missed = "People who call your number may not find this device now. The number could not be looked up now.";
    assert_eq!(view.problem, Some(format!("{missed} {silent}")));
    assert!(view.known_at.is_some());
    alice.switch("here");
    assert_eq!(bob.say_here().await.problem.as_deref(), Some(silent));
    for look in [false, true] {
        // An answer to anything else says as well that somebody answers.
        match look {
            true => bob.numbers.look_again(&bob.person).await,
            false => bob.offer(true).await,
        }
        let view = bob.view();
        assert_eq!((view.problem, view.known_at), (None, None), "{look}");
        alice.switch("off");
        assert!(bob.look_again().await.problem.is_some());
        alice.switch("here");
    }

    // A Home that knows nothing yet, as after a move, learns what is Bob's.
    bob.give_back().await.unwrap();
    std::fs::remove_file(&own).unwrap();
    assert!(bob.view().resting.is_empty());
    assert_eq!(bob.look_again().await.resting, std::slice::from_ref(&bobs));
    bob.take_again(&bobs).await.unwrap();
    std::fs::remove_file(&own).unwrap();
    assert_eq!(bob.look_again().await.number, Some(bobs));
}

/// `elastos://voicecall:1234-5678` as an app writes it. The person is asked for
/// somebody they know, and the right is for that one, so a number that is passed
/// on takes no right along. Falsifiers: let `with_a_person` not compare; keep the
/// number as the name of the right; let one app use up its person's lookups; let
/// `contact_by_number` not ask where the person is.
#[test]
fn an_app_calls_by_number_and_the_right_is_for_the_person() {
    use super::super::commands::{self, tests as apps, Asked, CommandCall, NumberCall};
    use elastos_common::command_set::{self, Command, Outcome, Reach, Service};
    let name = "an_app_calls_by_number_and_the_right_is_for_the_person";
    if !apps::alone(module_path!(), name) {
        return;
    }
    command_set::turn_on();
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    let runtime = runtime.enable_all().build().unwrap();
    runtime.block_on(async {
        let root = tempfile::tempdir().unwrap();
        let (_pair, alice, bob) = alice_and_bob(root.path()).await;
        for home in [&alice, &bob] {
            let folder = root.path().join("between").display().to_string();
            crate::config_file::update(&home.data, |table| {
                table.insert("command_set_folder".into(), folder.into());
                Ok(())
            })
            .unwrap();
            home.numbers.start_commands(&home.data).unwrap();
        }
        let mut app = apps::App::of(&alice.data, &alice.person, "a-1");
        app.context.principal_did = Some(alice.id.clone());
        let by_number = |service: &str, number: &str| format!("elastos://{service}:{number}");

        // Without numbers nobody is behind one.
        let (asked, answer) = app.asks(&by_number("messaging", "1234-5678")).await;
        assert_eq!((asked, &answer["code"]), (None, &json!("rejected")));
        alice.switch("here");
        bob.switch(&alice.device);
        let bobs = bob.take().await;
        let number = bobs.to_string();

        // The question and the right name Bob, and the app is told so.
        let to_bob = by_number("messaging", &bob.id);
        let to_number = by_number("messaging", &number);
        let (asked, answer) = app.asks(&to_number).await;
        assert_eq!(asked.as_deref(), Some(to_bob.as_str()));
        assert_eq!(answer["resource"], to_bob, "{answer}");
        let right = answer["token"].as_str().unwrap();
        for to in [&number, &bob.id] {
            let sent = app.command_with(right, &to_bob, &apps::text(to)).await;
            assert!(matches!(sent, Ok(Outcome::Message(_))), "{to}: {sent:?}");
        }
        let calls = by_number("voicecall", &number);
        let (_, answer) = app.asks(&calls).await;
        let call_bob = by_number("voicecall", &bob.id);
        assert_eq!(answer["resource"], call_bob);
        let call = answer["token"].as_str().unwrap();
        let dialed = app
            .command_with(call, &call_bob, &apps::dial(&number))
            .await;
        assert!(matches!(dialed, Ok(Outcome::Session(_))), "{dialed:?}");

        // No device of Bob has said "here" lately. By his number nothing goes out
        // and nothing is asked, and by his ID it does.
        let book = book_path(&alice.data, "built-in");
        let honest = std::fs::read(&book).unwrap();
        let mut nowhere: Value = serde_json::from_slice(&honest).unwrap();
        nowhere["numbers"][&number]["here"] = json!({});
        std::fs::write(&book, serde_json::to_vec(&nowhere).unwrap()).unwrap();
        let sent = app.command_with(right, &to_bob, &apps::text(&number)).await;
        assert_eq!(sent, Err("unreachable".into()));
        let (asked, answer) = app.asks(&to_number).await;
        assert_eq!((asked, &answer["code"]), (None, &json!("unreachable")));
        let sent = app.command_with(right, &to_bob, &apps::text(&bob.id)).await;
        assert!(matches!(sent, Ok(Outcome::Message(_))), "{sent:?}");
        std::fs::write(&book, &honest).unwrap();

        // Nobody is asked about a number that leads to no contact, for the wrong
        // person or by an app that may not ask.
        for odd in ["1234-5687", "12345678", "1234-5678"] {
            let (asked, answer) = app.asks(&by_number("messaging", odd)).await;
            assert_eq!(
                (asked, &answer["code"]),
                (None, &json!("rejected")),
                "{odd}"
            );
        }
        let mut other = apps::App::of(&alice.data, &alice.person, "a-2");
        let (asked, answer) = other.asks(&to_number).await;
        assert_eq!((asked, &answer["code"]), (None, &json!("denied")), "no ID");
        other.context.principal_did = Some(alice.id.clone());
        other.context.manifest_capabilities.clear();
        for number in [&number, "1234-5678"] {
            let (asked, answer) = other.asks(&by_number("messaging", number)).await;
            assert_eq!(asked, None, "its manifest names nobody");
            assert_ne!(answer["code"], "rejected", "and Home looks up nothing");
        }

        // What a command says of a number that is not the person of the right.
        let asker = Asker {
            person: Some(&alice.person),
            app: "a-1",
            launch: "a-1",
            since: Instant::now(),
        };
        let stranger = elastos_identity::derive_did(&[9; 32]).1;
        let says = async |right: &str, command: Command| {
            let reach = Reach::named(right).unwrap();
            let asked = Asked::Command(command);
            let call = CommandCall { reach, asked };
            let answer = commands::answer(&alice.data, &asker, &call, || false).await;
            words(&answer).to_string()
        };
        let to_stranger = by_number("messaging", &stranger);
        let elsewhere = says(&to_stranger, apps::text(&number)).await;
        assert_eq!(
            elsewhere,
            "this number leads to somebody else now, ask for them"
        );
        // A person has one spelling here, as in the name of the right.
        let address = says(&to_bob, apps::text(&to_number)).await;
        assert_eq!(address, "the person did not allow this app that");

        // Bob passes the number on. The right is still for him, by his ID.
        let me = bob.view().contacts[0].id.clone();
        bob.numbers
            .offer_number(&bob.person, &bobs, Some(&me))
            .await
            .unwrap();
        alice.look_again().await;
        alice.take_again(&bobs).await.unwrap();
        let sent = app.command_with(right, &to_bob, &apps::text(&number)).await;
        assert_eq!(sent, Err("rejected".into()));
        // It leads to Alice herself by now, who is no contact of hers.
        let (asked, answer) = app.asks(&to_number).await;
        assert_eq!((asked, &answer["code"]), (None, &json!("rejected")));
        let sent = app.command_with(right, &to_bob, &apps::text(&bob.id)).await;
        assert!(matches!(sent, Ok(Outcome::Message(_))), "{sent:?}");

        // One app cannot use up the lookups of its person. It is told to wait
        // as soon after a number that somebody has, or it could tell the two
        // apart by that.
        let service = Service::Messaging;
        let mut refused = Vec::new();
        for (app, number) in [
            ("a-1", "1234-5678"),
            ("a-3", "1234-5678"),
            ("a-4", number.as_str()),
        ] {
            let asker = Asker {
                app,
                launch: app,
                ..asker
            };
            let mut answers = Vec::new();
            for _ in 0..=APP_MISSES {
                let number = number.to_string();
                let call = NumberCall { service, number };
                let answer = commands::right_by_number(&alice.data, &asker, &call, || false).await;
                answers.push(answer.to_string());
            }
            let first: Value = serde_json::from_str(&answers[0]).unwrap();
            let last: Value = serde_json::from_str(answers.last().unwrap()).unwrap();
            assert_eq!(
                (&first["code"], &last["code"]),
                (&json!("rejected"), &json!("busy")),
                "{app}"
            );
            refused.push(answers);
        }
        assert_eq!(refused[1], refused[2]);
        let own = alice.name_of("1234-5678").await.unwrap_err();
        assert_eq!(own, told(Refused::Unknown));
    });
}
