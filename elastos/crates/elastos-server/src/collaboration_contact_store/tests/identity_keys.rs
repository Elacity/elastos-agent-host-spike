//! A contact's key was stolen: what the contact's new key can do, and what a
//! thief with the old one cannot.

use super::*;
use crate::collaboration_profile_authority::renewed_profile_for_test;
use crate::identity_renewal::{
    identity_key_digits, sign_renewal_key_notice, sign_renewal_step, SignedRenewalKeyNotice,
    SignedRenewalStep,
};

/// Whoever holds a key of an identity: the person, or the thief.
#[derive(Clone)]
struct Holder {
    key: SigningKey,
    renewal_key: SigningKey,
    renewals: Vec<SignedRenewalStep>,
    device: SigningKey,
    profile: VerifiedCollaborationProfileDocument,
}

fn key() -> SigningKey {
    generate_keypair().0
}

impl Holder {
    /// A contact of `fixture`, with a renewal key nobody was told of yet.
    fn contact_of(fixture: &Fixture) -> Self {
        let (key, device) = (key(), key());
        let profile = accepted_contact_with_profile(fixture, &key, &device);
        Self {
            key,
            renewal_key: self::key(),
            renewals: Vec::new(),
            device,
            profile,
        }
    }

    /// Everything the Recovery Kit holds, on a computer of the thief. The
    /// renewal key is not in it.
    fn stolen(&self) -> Self {
        Self {
            renewal_key: key(),
            device: key(),
            ..self.clone()
        }
    }

    fn did(&self) -> &str {
        &self.profile.document().profile_did
    }

    fn endpoint(&self) -> String {
        device_did(&self.device)
    }

    fn notice(&self) -> SignedRenewalKeyNotice {
        sign_renewal_key_notice(&self.key, &device_did(&self.renewal_key)).unwrap()
    }

    /// Exchanges the key and signs the first Profile with the new one.
    fn exchange(&mut self, at: u64) {
        let (new_key, next_renewal_key) = (key(), key());
        self.renewals = sign_renewal_step(
            self.did(),
            &self.renewals,
            &self.key,
            &self.renewal_key,
            &new_key,
            &device_did(&next_renewal_key),
        )
        .unwrap();
        (self.key, self.renewal_key) = (new_key, next_renewal_key);
        self.sign(at);
    }

    /// The next revision, from this device.
    fn sign(&mut self, at: u64) {
        self.profile = renewed_profile_for_test(
            &self.key,
            &self.profile,
            &self.renewals,
            &self.endpoint(),
            at,
        )
        .unwrap();
    }

    fn digits(&self) -> String {
        identity_key_digits(self.did(), &device_did(&self.key))
    }

    /// Announces the newest Profile to `fixture`.
    fn announce(&self, fixture: &Fixture, at: u64) -> anyhow::Result<ContactStoreWrite> {
        fixture.store.apply_accepted_profile_chain(
            &[signed_bytes(&self.profile)],
            &self.endpoint(),
            at,
        )
    }

    fn remote_identity(&self) -> RemoteIdentity {
        RemoteIdentity {
            device_key: self.device.clone(),
            profile: self.profile.clone(),
        }
    }

    /// Asks `fixture` by its ID to be added.
    fn ask(&self, fixture: &Fixture, at: u64) -> anyhow::Result<ContactStoreWrite> {
        let request = profile_scope_request(
            &self.device,
            &self.profile,
            &fixture.local_profile.document().profile_did,
            at,
        );
        fixture
            .store
            .record_incoming_profile_contact_request(&request, at)
    }
}

fn the_contact(fixture: &Fixture) -> CollaborationAcceptedContact {
    let snapshot = fixture.store.snapshot().unwrap();
    assert_eq!(snapshot.contacts().len(), 1);
    assert!(snapshot.on_hold().is_empty());
    snapshot.contacts()[0].clone()
}

fn assert_on_hold(fixture: &Fixture, before: &CollaborationAcceptedContact) {
    let snapshot = fixture.store.snapshot().unwrap();
    assert!(snapshot.contacts().is_empty(), "nothing may reach them");
    assert_eq!(snapshot.on_hold(), std::slice::from_ref(before));
    assert!(fixture
        .store
        .accepted_profile(before.remote_profile_did())
        .unwrap()
        .is_none());
    let read = fixture.store.read_only_snapshot().unwrap();
    assert_eq!(
        read.relationship_with(before.remote_profile_did(), NOW)
            .unwrap(),
        CollaborationContactRelationship::OnHold {
            conversation_id: before.conversation_id().to_string()
        }
    );
    assert_eq!(
        read.display_name_for(before.remote_profile_did(), NOW)
            .unwrap()
            .as_deref(),
        Some("Remote")
    );
}

#[test]
fn a_contact_whose_renewal_key_is_known_goes_on_with_the_new_key() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let before = the_contact(&fixture);
    let endpoint = alice.endpoint();
    assert_eq!(
        fixture
            .store
            .apply_renewal_key_notice(&alice.notice(), &endpoint, NOW + 3)
            .unwrap(),
        ContactStoreWrite::Recorded
    );
    assert_eq!(the_contact(&fixture), before);
    let mut thief = alice.stolen();

    // The thief signed far more revisions, long after the clock of anybody.
    for _ in 0..20 {
        thief.sign(NOW + 1_000_000);
    }
    alice.device = key();
    alice.exchange(NOW + 10);
    assert_eq!(
        alice.announce(&fixture, NOW + 11).unwrap(),
        ContactStoreWrite::Recorded
    );
    let after = the_contact(&fixture);
    assert_eq!(after.remote_profile_did(), before.remote_profile_did());
    assert_eq!(after.conversation_id(), before.conversation_id());
    assert_eq!(after.added_at(), before.added_at());
    assert_eq!(after.remote_presence_device_did(), alice.endpoint());
    assert_eq!(
        alice.announce(&fixture, NOW + 12).unwrap(),
        ContactStoreWrite::Replayed
    );

    // The old key does nothing here any more, nor a step of the thief's own.
    assert!(thief.announce(&fixture, NOW + 13).is_err());
    thief.exchange(NOW + 2_000_000);
    assert!(thief.announce(&fixture, NOW + 14).is_err());
    thief.exchange(NOW + 2_000_001);
    assert!(thief.announce(&fixture, NOW + 15).is_err());
    assert_eq!(the_contact(&fixture), after);

    // The person goes on: a new name, and another exchange.
    alice.sign(NOW + 20);
    assert_eq!(
        alice.announce(&fixture, NOW + 21).unwrap(),
        ContactStoreWrite::Recorded
    );
    alice.exchange(NOW + 30);
    assert_eq!(
        alice.announce(&fixture, NOW + 31).unwrap(),
        ContactStoreWrite::Recorded
    );
}

/// Before the exchange the thief was accepted once more, with a Profile dated
/// far ahead. No date outranks the later key.
#[test]
fn a_profile_dated_far_ahead_does_not_stand_before_the_new_key() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let endpoint = alice.endpoint();
    fixture
        .store
        .apply_renewal_key_notice(&alice.notice(), &endpoint, NOW + 3)
        .unwrap();
    let mut thief = alice.stolen();
    thief.sign(NOW + 1_000_000);
    decide_incoming_profile_request(
        &fixture,
        &thief.remote_identity(),
        CollaborationContactDecision::Accepted,
        NOW + 5,
    );
    assert_eq!(
        the_contact(&fixture).remote_presence_device_did(),
        thief.endpoint()
    );
    alice.exchange(NOW + 10);
    assert_eq!(
        alice.announce(&fixture, NOW + 11).unwrap(),
        ContactStoreWrite::Recorded
    );
    assert_eq!(
        the_contact(&fixture).remote_presence_device_did(),
        alice.endpoint()
    );
    let stands = fixture.store.accepted_profile(alice.did()).unwrap();
    assert_eq!(stands.unwrap(), alice.profile);
}

/// The contact's Home was off for weeks and meets two exchanges at once.
#[test]
fn a_home_that_was_off_takes_several_exchanges_together() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let endpoint = alice.endpoint();
    fixture
        .store
        .apply_renewal_key_notice(&alice.notice(), &endpoint, NOW + 3)
        .unwrap();
    let mut thief = alice.stolen();
    thief.sign(NOW + 5);
    // The thief was there first with a revision of the old key.
    thief.announce(&fixture, NOW + 6).unwrap();
    for round in 0..3 {
        alice.exchange(NOW + 10 + round);
        for _ in 0..9 {
            alice.sign(NOW + 10 + round);
        }
    }
    let weeks_later = NOW + 40 * 24 * 60 * 60;
    assert_eq!(
        alice.announce(&fixture, weeks_later).unwrap(),
        ContactStoreWrite::Recorded
    );
    assert_eq!(
        the_contact(&fixture).remote_presence_device_did(),
        alice.endpoint()
    );
}

#[test]
fn a_new_key_without_a_proof_puts_the_contact_on_hold_until_the_digits_are_typed() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let before = the_contact(&fixture);
    let did = alice.did().to_string();
    let mut thief = alice.stolen();
    assert!(fixture
        .store
        .type_identity_digits(&did, &alice.digits(), NOW + 9)
        .is_err());

    alice.device = key();
    alice.exchange(NOW + 10);
    assert_eq!(
        alice.announce(&fixture, NOW + 11).unwrap(),
        ContactStoreWrite::OnHold
    );
    assert_on_hold(&fixture, &before);

    // Now neither key counts: not the old one, and not a claim of the thief.
    thief.sign(NOW + 12);
    assert!(thief.announce(&fixture, NOW + 13).is_err());
    thief.exchange(NOW + 14);
    assert_eq!(
        thief.announce(&fixture, NOW + 15).unwrap(),
        ContactStoreWrite::OnHold
    );
    assert_on_hold(&fixture, &before);

    let type_in = |typed: &str| fixture.store.type_identity_digits(&did, typed, NOW + 16);
    assert!(type_in("1234").is_err());
    assert_eq!(
        type_in("0000 0000 0000 0000 0000 0000").unwrap(),
        TypedDigits::NotSeenYet
    );
    // A mistake can be put right, and typing alone sends nothing to anybody.
    assert_eq!(
        type_in(&alice.digits().replace(' ', "-")).unwrap(),
        TypedDigits::Fit
    );
    assert_on_hold(&fixture, &before);

    assert!(thief.announce(&fixture, NOW + 17).is_err());
    assert_eq!(
        alice.announce(&fixture, NOW + 18).unwrap(),
        ContactStoreWrite::Recorded
    );
    let after = the_contact(&fixture);
    assert_eq!(after.conversation_id(), before.conversation_id());
    assert_eq!(after.remote_presence_device_did(), alice.endpoint());
    assert!(thief.announce(&fixture, NOW + 19).is_err());
    assert_eq!(the_contact(&fixture), after);
}

/// The thief comes first and often. The digits are kept, not the claims, so the
/// person's key counts also when it comes last.
#[test]
fn a_flood_of_claims_cannot_shut_the_person_out() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let before = the_contact(&fixture);
    let did = alice.did().to_string();
    let stolen = alice.stolen();
    let flood = |from: u64| {
        for number in 0..20 {
            let mut thief = stolen.clone();
            thief.exchange(from + number);
            let _ = thief.announce(&fixture, from + number);
        }
    };
    flood(NOW + 10);
    assert_on_hold(&fixture, &before);
    alice.exchange(NOW + 40);
    assert_eq!(
        fixture
            .store
            .type_identity_digits(&did, &alice.digits(), NOW + 41)
            .unwrap(),
        TypedDigits::NotSeenYet
    );
    flood(NOW + 50);
    assert_on_hold(&fixture, &before);
    assert_eq!(
        alice.announce(&fixture, NOW + 80).unwrap(),
        ContactStoreWrite::Recorded
    );
    assert_eq!(
        the_contact(&fixture).conversation_id(),
        before.conversation_id()
    );
}

#[test]
fn only_the_first_renewal_key_of_a_contact_counts() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let endpoint = alice.endpoint();
    let mut thief = alice.stolen();
    let tell = |notice: &SignedRenewalKeyNotice, endpoint: &str, at: u64| {
        fixture.store.apply_renewal_key_notice(notice, endpoint, at)
    };
    // Not from another device, and not from somebody who is no contact.
    assert!(tell(&alice.notice(), &thief.endpoint(), NOW + 3).is_err());
    let stranger = sign_renewal_key_notice(&key(), &device_did(&key())).unwrap();
    assert!(tell(&stranger, &endpoint, NOW + 3).is_err());

    assert_eq!(
        tell(&alice.notice(), &endpoint, NOW + 4).unwrap(),
        ContactStoreWrite::Recorded
    );
    assert_eq!(
        tell(&alice.notice(), &endpoint, NOW + 5).unwrap(),
        ContactStoreWrite::Replayed
    );
    assert!(tell(&thief.notice(), &endpoint, NOW + 6).is_err());
    let before = the_contact(&fixture);
    thief.exchange(NOW + 7);
    assert!(thief.announce(&fixture, NOW + 8).is_err());
    assert_eq!(the_contact(&fixture), before, "a refused key pauses nobody");

    let old_notice = alice.notice();
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap();
    assert!(tell(&old_notice, &alice.endpoint(), NOW + 12).is_err());
}

#[test]
fn a_request_signed_with_an_exchanged_key_is_refused() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let endpoint = alice.endpoint();
    let stolen = alice.stolen();
    fixture
        .store
        .apply_renewal_key_notice(&alice.notice(), &endpoint, NOW + 3)
        .unwrap();
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap();
    let local = fixture.local_profile.document().profile_did.clone();
    fixture
        .store
        .record_local_contact_revocation(
            &revocation_bytes(&fixture.local_key, &local, alice.did(), NOW + 12),
            &fixture.local_profile,
            NOW + 12,
        )
        .unwrap();

    let mut thief = stolen.stolen();
    thief.sign(NOW + 20);
    assert!(thief.ask(&fixture, NOW + 21).is_err());
    thief.exchange(NOW + 22);
    assert!(thief.ask(&fixture, NOW + 23).is_err());
    assert_eq!(
        alice.ask(&fixture, NOW + 24).unwrap(),
        ContactStoreWrite::Recorded
    );
}

#[test]
fn a_person_met_before_needs_a_proof_and_a_stranger_does_not() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let local = fixture.local_profile.document().profile_did.clone();
    fixture
        .store
        .record_local_contact_revocation(
            &revocation_bytes(&fixture.local_key, &local, alice.did(), NOW + 5),
            &fixture.local_profile,
            NOW + 5,
        )
        .unwrap();
    let mut thief = alice.stolen();
    alice.exchange(NOW + 10);
    thief.exchange(NOW + 10);
    assert!(alice.ask(&fixture, NOW + 11).is_err());
    assert!(thief.ask(&fixture, NOW + 11).is_err());
    // What was refused is not remembered for this whole Home either.
    assert_eq!(
        crate::known_identity_keys::shared_id(&fixture.data_root, alice.did()).unwrap(),
        alice.did()
    );
    // The person hands over their ID as it is now, and it names their new key.
    fixture
        .store
        .expect_identity_key(alice.did(), &device_did(&alice.key), NOW + 12)
        .unwrap();
    assert!(thief.ask(&fixture, NOW + 13).is_err());
    assert_eq!(
        alice.ask(&fixture, NOW + 14).unwrap(),
        ContactStoreWrite::Recorded
    );

    // Nobody here ever met this one; their ID is new to this Home as a whole.
    let elsewhere = Fixture::new();
    let mut stranger = Holder::contact_of(&elsewhere);
    stranger.exchange(NOW + 10);
    assert_eq!(
        stranger.ask(&fixture, NOW + 15).unwrap(),
        ContactStoreWrite::Recorded
    );
}

/// Adding somebody by the ID they hand over after an exchange: the thief who
/// answers in their place is refused.
#[test]
fn an_id_that_names_the_new_key_reaches_no_thief() {
    let fixture = Fixture::new();
    let elsewhere = Fixture::new();
    let mut alice = Holder::contact_of(&elsewhere);
    let mut thief = alice.stolen();
    let mut thief_with_a_step = alice.stolen();
    thief.sign(NOW + 5);
    thief_with_a_step.exchange(NOW + 5);
    alice.exchange(NOW + 10);

    fixture
        .store
        .expect_identity_key(alice.did(), &device_did(&alice.key), NOW + 20)
        .unwrap();
    // The request itself is sealed for that key, before anything of hers came.
    assert_eq!(
        fixture.store.key_to_write_to(alice.did()).unwrap(),
        device_did(&alice.key)
    );
    let request = profile_scope_request(
        &fixture.local_key,
        &fixture.local_profile,
        alice.did(),
        NOW + 21,
    );
    fixture
        .store
        .record_outgoing_profile_contact_request(&request, NOW + 21)
        .unwrap();
    let answer = |who: &Holder, at: u64| {
        let who = who.remote_identity();
        let receipt = profile_scope_receipt(
            &who.device_key,
            &request,
            CollaborationContactDecision::Accepted,
            at,
        );
        fixture
            .store
            .record_profile_contact_decision(&receipt, &signed_bytes(&who.profile), at)
    };
    assert!(answer(&thief, NOW + 22).is_err());
    assert!(answer(&thief_with_a_step, NOW + 23).is_err());
    assert!(fixture.store.snapshot().unwrap().contacts().is_empty());
    // An ID with a wrong key keeps the person out until the right one is typed.
    let expect = |key_did: &str, at: u64| {
        fixture
            .store
            .expect_identity_key(alice.did(), key_did, at)
            .unwrap();
    };
    expect(&device_did(&key()), NOW + 23);
    assert!(answer(&alice, NOW + 23).is_err());
    expect(&device_did(&alice.key), NOW + 24);
    // The person exchanged the key once more since; the ID still leads to them.
    alice.exchange(NOW + 24);
    assert_eq!(
        answer(&alice, NOW + 25).unwrap(),
        ContactStoreWrite::Recorded
    );
    assert_eq!(
        the_contact(&fixture).remote_presence_device_did(),
        alice.endpoint()
    );
    thief.sign(NOW + 30);
    assert!(thief.announce(&fixture, NOW + 31).is_err());
}

/// The key of an ID and the request to it are one step: a request that finds no
/// place leaves nothing about the key behind.
#[test]
fn a_request_without_a_place_leaves_no_key_behind() {
    let fixture = Fixture::new();
    let ask = |did: &str, key_did: Option<&str>, at: u64| {
        let request = profile_scope_request(&fixture.local_key, &fixture.local_profile, did, at);
        fixture
            .store
            .record_outgoing_profile_contact_request_to_key(&request, key_did, at)
    };
    for _ in 0..MAX_WAITING_OUTGOING_PROFILE_REQUESTS {
        ask(&device_did(&key()), None, NOW).unwrap();
    }
    let (late, new_key) = (device_did(&key()), device_did(&key()));
    assert!(ask(&late, Some(&new_key), NOW + 1).is_err());
    assert!(!key_state_path(&fixture).exists());
    // Once the others are over, the same request and its key find a place.
    let over = NOW + 40 * 24 * 60 * 60;
    ask(&late, Some(&new_key), over).unwrap();
    let read = fixture.store.read_only_snapshot().unwrap();
    assert!(read.expects_identity_key(&late, &new_key, None));
    assert_eq!(read.outgoing_pending_requests(over).unwrap().len(), 1);
}

/// Somebody hands over a false ID of a contact. The contact is back with the ID
/// that names the key which counted before, or once they exchange their key.
#[test]
fn a_contact_comes_back_after_a_false_id_was_added() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let first = the_contact(&fixture);
    let hand_over = |key_did: &str, at: u64| {
        let store = &fixture.store;
        store.expect_identity_key(first.remote_profile_did(), key_did, at)
    };
    hand_over(&device_did(&key()), NOW + 3).unwrap();
    assert_on_hold(&fixture, &first);
    alice.sign(NOW + 4);
    assert!(alice.announce(&fixture, NOW + 5).is_err());
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap_err();
    fixture
        .store
        .type_identity_digits(alice.did(), &alice.digits(), NOW + 12)
        .unwrap();
    alice.announce(&fixture, NOW + 13).unwrap();

    let after = the_contact(&fixture);
    hand_over(&device_did(&key()), NOW + 20).unwrap();
    assert!(fixture.store.snapshot().unwrap().contacts().is_empty());
    let read = |key_did: &str| {
        let read = fixture.store.read_only_snapshot().unwrap();
        read.expects_identity_key(alice.did(), key_did, None)
    };
    let own = device_did(&alice.key);
    assert!(!read(&own), "the wrong key was handed over later");
    hand_over(&own, NOW + 21).unwrap();
    assert!(read(&own));
    assert_eq!(the_contact(&fixture), after);
}

/// A thief named a renewal key of their own to this contact first, so the
/// person's own step is refused. Their new ID, handed over, outweighs it.
#[test]
fn a_new_id_outweighs_a_renewal_key_that_a_thief_named() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let before = the_contact(&fixture);
    let mut thief = alice.stolen();
    fixture
        .store
        .apply_renewal_key_notice(&thief.notice(), &alice.endpoint(), NOW + 3)
        .unwrap();
    alice.exchange(NOW + 10);
    assert!(alice.announce(&fixture, NOW + 11).is_err());
    fixture
        .store
        .expect_identity_key(alice.did(), &device_did(&alice.key), NOW + 12)
        .unwrap();
    assert_on_hold(&fixture, &before);
    thief.exchange(NOW + 13);
    assert!(thief.announce(&fixture, NOW + 14).is_err());
    alice.announce(&fixture, NOW + 15).unwrap();
    let now = the_contact(&fixture);
    assert_eq!(now.conversation_id(), before.conversation_id());
}

/// A person's request that waits here brings the key which their ID names.
#[test]
fn a_waiting_request_shows_the_key_of_its_person() {
    let fixture = Fixture::new();
    let elsewhere = Fixture::new();
    let mut alice = Holder::contact_of(&elsewhere);
    alice.exchange(NOW + 10);
    alice.ask(&fixture, NOW + 11).unwrap();
    let read = fixture.store.read_only_snapshot().unwrap();
    let asked = read.pending_incoming_requests(NOW + 12).unwrap();
    let asked_in = Some(asked[0].request_hash());
    let expects = |key_did: &str| read.expects_identity_key(alice.did(), key_did, asked_in);
    assert!(expects(&device_did(&alice.key)));
    assert!(!expects(&device_did(&key())));
    // What was handed over counts before what came with a request.
    let handed = device_did(&key());
    fixture
        .store
        .expect_identity_key(alice.did(), &handed, NOW + 13)
        .unwrap();
    let read = fixture.store.read_only_snapshot().unwrap();
    assert!(!read.expects_identity_key(alice.did(), &device_did(&alice.key), asked_in));
    assert!(read.expects_identity_key(alice.did(), &handed, asked_in));
}

/// Whether a waiting request can be accepted is foretold by the rules of the
/// answer itself, and foretelling it remembers nothing.
#[test]
fn a_waiting_request_counts_as_long_as_it_can_be_accepted() {
    let fixture = Fixture::new();
    let elsewhere = Fixture::new();
    let mut alice = Holder::contact_of(&elsewhere);
    let first = alice.profile.clone();
    let mut thief = alice.stolen();
    alice.exchange(NOW + 10);
    let local = fixture.local_profile.document().profile_did.clone();
    let local_ad = advertisement_with_profile(&fixture.local_key, &fixture.local_profile, NOW);
    fixture
        .store
        .store_local_advertisement(&local_ad, NOW)
        .unwrap();
    let request = profile_scope_request(&alice.device, &alice.profile, &local, NOW + 11);
    fixture
        .store
        .record_incoming_profile_contact_request(&request, NOW + 11)
        .unwrap();
    let asked = collaboration_message_envelope_sha256(&request);
    let counts = |request: &str| {
        let read = fixture.store.read_only_snapshot().unwrap();
        read.request_key_counts(request)
    };
    let accept = |at: u64| {
        fixture.store.record_profile_contact_decision(
            &profile_scope_receipt(
                &fixture.local_key,
                &request,
                CollaborationContactDecision::Accepted,
                at,
            ),
            &signed_bytes(&fixture.local_profile),
            at,
        )
    };

    // This Home remembers a limited number of people, so it can forget her.
    let community = fixture
        .data_root
        .join("collaboration/known-identity-keys.json");
    fs::remove_file(&community).unwrap();
    assert!(counts(&asked).unwrap());
    assert!(!community.exists(), "a look remembers nothing");

    // Then somebody can ask with her first key too, and nothing tells which of
    // the two she has.
    let earlier = outgoing_request_with_profile(
        &alice.device,
        &first,
        &local,
        &collaboration_message_envelope_sha256(&local_ad),
        NOW + 12,
    );
    fixture
        .store
        .record_incoming_contact_request(&earlier, NOW + 12)
        .unwrap();
    assert!(!counts(&asked).unwrap());
    assert!(accept(NOW + 13).is_err());

    // Her ID, handed over, does, also when Community saw a thief's exchange first.
    thief.exchange(NOW + 13);
    assert!(crate::known_identity_keys::admit(&fixture.data_root, &thief.profile).unwrap());
    fixture
        .store
        .expect_identity_key(alice.did(), &device_did(&alice.key), NOW + 14)
        .unwrap();
    assert!(counts(&asked).unwrap());
    assert!(!counts(&collaboration_message_envelope_sha256(&earlier)).unwrap());
    accept(NOW + 15).unwrap();
}

#[test]
fn nobody_ends_a_contact_that_is_on_hold_but_the_person_here() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let before = the_contact(&fixture);
    let thief = alice.clone();
    alice.device = key();
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap();
    let local = fixture.local_profile.document().profile_did.clone();
    assert!(fixture
        .store
        .apply_remote_contact_revocation(
            &revocation_bytes(&thief.device, thief.did(), &local, NOW + 12),
            &thief.endpoint(),
            NOW + 12,
        )
        .is_err());
    assert_on_hold(&fixture, &before);
    fixture
        .store
        .record_local_contact_revocation(
            &revocation_bytes(&fixture.local_key, &local, alice.did(), NOW + 13),
            &fixture.local_profile,
            NOW + 13,
        )
        .unwrap();
    let snapshot = fixture.store.snapshot().unwrap();
    assert!(snapshot.contacts().is_empty() && snapshot.on_hold().is_empty());
    assert_eq!(snapshot.removed().len(), 1);
}

fn key_state_path(fixture: &Fixture) -> PathBuf {
    rooted_localhost_fs_path(
        &fixture.data_root,
        &format!(
            "{}/.AppData/ElastOS/People/identity-key-state.json",
            fixture.localhost_root
        ),
    )
    .unwrap()
}

/// A Home that goes back to the version before this one reads its contacts.
#[test]
fn the_contact_files_stay_as_an_earlier_version_knows_them() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let endpoint = alice.endpoint();
    let files = || {
        [
            protected_plaintext(&fixture, &fixture.store.state_object_uri()),
            protected_plaintext(&fixture, &fixture.store.profile_state_object_uri()),
        ]
    };
    let untouched = files();
    assert!(
        !key_state_path(&fixture).exists(),
        "nothing new without need"
    );
    fixture
        .store
        .apply_renewal_key_notice(&alice.notice(), &endpoint, NOW + 3)
        .unwrap();
    alice.device = key();
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap();
    alice.sign(NOW + 12);
    alice.announce(&fixture, NOW + 13).unwrap();
    assert_eq!(files(), untouched);
    let after = the_contact(&fixture);

    // The earlier version does not know the new file and goes on without it.
    let kept = fixture.data_root.join("kept");
    fs::rename(key_state_path(&fixture), &kept).unwrap();
    assert_eq!(the_contact(&fixture).remote_presence_device_did(), endpoint);
    // Back on this version, the new key counts as before.
    fs::rename(kept, key_state_path(&fixture)).unwrap();
    assert_eq!(the_contact(&fixture), after);
}

/// Undo brings this version back after a later one wrote the file. A field it
/// does not know closes nobody's contacts, and the new key goes on to count.
#[test]
fn a_key_file_of_a_later_version_still_opens_the_contacts() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let endpoint = alice.endpoint();
    fixture
        .store
        .apply_renewal_key_notice(&alice.notice(), &endpoint, NOW + 3)
        .unwrap();
    let mut thief = alice.stolen();
    alice.device = key();
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap();
    let after = the_contact(&fixture);

    let uri = format!(
        "{}/.AppData/ElastOS/People/identity-key-state.json",
        fixture.localhost_root
    );
    let bytes = protected_plaintext(&fixture, &uri).unwrap();
    let mut later: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    later["written_by"] = "a later version".into();
    later["identities"][0]["seen_in"] = "a room".into();
    later["identities"][0]["renewals"][0]["seen_at"] = 5.into();
    crate::auth::write_protected_principal_root_object(
        &fixture.data_root,
        &fixture.principal_id,
        &fixture.localhost_root,
        &uri,
        &key_state_path(&fixture),
        later.to_string().as_bytes(),
    )
    .unwrap();
    assert_eq!(the_contact(&fixture), after);
    thief.sign(NOW + 12);
    assert!(thief.announce(&fixture, NOW + 13).is_err());
    alice.sign(NOW + 14);
    assert_eq!(
        alice.announce(&fixture, NOW + 15).unwrap(),
        ContactStoreWrite::Recorded
    );
    assert_eq!(
        the_contact(&fixture).remote_presence_device_did(),
        alice.endpoint()
    );
}

/// Unknown is not "no new key": without the file, a thief could come back.
#[test]
fn a_damaged_key_file_stops_the_contacts_instead_of_forgetting_a_new_key() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap();
    fs::write(key_state_path(&fixture), b"{}").unwrap();
    assert!(fixture.store.snapshot().is_err());
}

#[test]
fn a_kit_brings_new_keys_and_never_an_exchanged_one() {
    let fixture = Fixture::new();
    let mut alice = Holder::contact_of(&fixture);
    let endpoint = alice.endpoint();
    fixture
        .store
        .apply_renewal_key_notice(&alice.notice(), &endpoint, NOW + 3)
        .unwrap();
    let local = fixture.local_profile.document().profile_did.clone();
    let export = || {
        export_identity_keys_for_recovery(
            &fixture.data_root,
            &fixture.principal_id,
            &fixture.localhost_root,
        )
        .unwrap()
        .unwrap()
    };
    let restore = |kit: &serde_json::Value, did: &str| {
        restore_identity_keys_for_recovery(
            &fixture.data_root,
            &fixture.principal_id,
            &fixture.localhost_root,
            kit,
            did,
        )
    };
    let old_kit = export();
    let stolen = alice.profile.clone();
    alice.device = key();
    alice.exchange(NOW + 10);
    alice.announce(&fixture, NOW + 11).unwrap();
    let after = the_contact(&fixture);
    let new_kit = export();

    restore(&old_kit, &local).unwrap();
    assert_eq!(the_contact(&fixture), after);
    // On a new computer the Kit is all there is.
    fs::remove_file(key_state_path(&fixture)).unwrap();
    assert_ne!(the_contact(&fixture), after);
    restore(&old_kit, &local).unwrap();
    // Also from a later version, which may say more than this one knows.
    let mut later = new_kit.clone();
    later["written_by"] = "a later version".into();
    later["identities"][0]["seen_in"] = "a room".into();
    restore(&later, &local).unwrap();
    assert_eq!(the_contact(&fixture), after);

    // Community and rooms go by a file that no Kit has. Without it, a thief with
    // the old key would speak there as this contact.
    let community = fixture
        .data_root
        .join("collaboration/known-identity-keys.json");
    fs::remove_file(&community).unwrap();
    restore(&new_kit, &local).unwrap();
    assert!(!crate::known_identity_keys::admit(&fixture.data_root, &stolen).unwrap());
    // A Home that cannot write it down does not say that all came back.
    fs::write(&community, b"{}").unwrap();
    assert!(restore(&new_kit, &local).is_err());
    fs::remove_file(&community).unwrap();

    assert!(restore(&new_kit, alice.did()).is_err());
    let mut changed = new_kit.clone();
    changed["identities"][0]["renewals"] = serde_json::json!([]);
    assert!(restore(&changed, &local).is_err());
    assert_eq!(the_contact(&fixture), after);
}
