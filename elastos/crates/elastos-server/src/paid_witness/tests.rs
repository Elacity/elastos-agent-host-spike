use super::*;
use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
use elastos_common::access_witness::{AccessWitness, MAX_WITNESSES, MIN_WITNESSES};
use elastos_common::AccessProofError;
use k256::ecdsa::SigningKey as WalletKey;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// A wallet of the test, from one byte.
pub(crate) fn wallet_key(seed: u8) -> WalletKey {
    WalletKey::from_slice(&[seed; 32]).unwrap()
}

/// What Wallet does with a message that a person agreed to.
pub(crate) fn wallet_sign(key: &WalletKey, text: &str) -> String {
    let hash = elastos_runtime::auth::ethereum_signed_message_hash(text.as_bytes());
    let (signature, id) = key.sign_prehash_recoverable(&hash).unwrap();
    format!(
        "0x{}{:02x}",
        hex::encode(signature.to_bytes()),
        27 + id.to_byte()
    )
}

pub(crate) fn address_of(key: &WalletKey) -> String {
    let signature = wallet_sign(key, "who");
    elastos_runtime::auth::recover_evm_address("who", &signature)
        .unwrap()
        .0
}

fn item() -> AccessPolicy {
    AccessPolicy {
        chain: "local-test".into(),
        contract: format!("0x{}", "ab".repeat(20)),
        item_id: "7".into(),
        witnesses: Vec::new(),
    }
}

/// A Home of its own, with its public name.
fn a_home() -> (tempfile::TempDir, String) {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let did = elastos_identity::load_or_create_did(home.path()).unwrap().1;
    (home, did)
}

fn yes_of(key: &WalletKey, home: &str, until: u64) -> Yes {
    let text = yes_text(&item().canonical_item_id(), home, until);
    Yes {
        home: home.into(),
        until,
        signature: wallet_sign(key, &text),
    }
}

fn the_ask() -> WitnessAsk {
    WitnessAsk {
        holder: "holder:1".into(),
        nonce: hex::encode([5; 32]),
    }
}

fn question(home: &Path, yes: Yes) -> Question {
    Question::sign(home, &item(), &the_ask(), "session-1", yes).unwrap()
}

fn now() -> u64 {
    crate::auth::now_ts()
}

#[tokio::test]
async fn a_witness_looks_for_the_wallet_that_said_yes() {
    let ((asker, asker_did), (witness, witness_did)) = (a_home(), a_home());
    let key = wallet_key(1);
    let good = question(asker.path(), yes_of(&key, &asker_did, now() + 600));
    let said = answer(
        witness.path(),
        good.clone(),
        now(),
        async |policy, wallet| {
            assert_eq!((policy, wallet), (item(), address_of(&key)));
            Ok((true, 9, now()))
        },
    )
    .await
    .unwrap();
    // The app counts it, under the name of the witness and no other.
    let policy = AccessPolicy {
        witnesses: vec![AccessWitness {
            key: witness_did,
            address: "https://w.example".into(),
        }],
        ..item()
    };
    let yes = WitnessYes { witness: 0, said };
    let (proof, signature) = yes.proof(&policy, &the_ask(), "session-1").unwrap();
    assert_eq!((proof.block, proof.expires_at), (9, yes.said.expires_at));
    assert!(checked_at(&yes.said) <= now());
    let (nonce, item_id) = ([5; 32], item().canonical_item_id());
    let mut count = WitnessCount::new(WitnessQuestion {
        witnesses: &policy.witnesses,
        item_id: &item_id,
        holder: "holder:1",
        session: "session-1",
        nonce: &nonce,
    });
    count.add(&proof, &signature).unwrap();

    let look = async |answer: Result<(bool, u64, u64), AccessDenial>| {
        super::answer(witness.path(), good.clone(), now(), async |_, _| {
            answer.clone()
        })
        .await
    };
    assert_eq!(look(Ok((false, 9, now()))).await, Err(No::NotHeld));
    let down = AccessDenial::Unavailable("down".into());
    assert_eq!(look(Err(down)).await, Err(No::Unknown));
    // A look that is too old, or from the future, is not signed.
    assert_eq!(look(Ok((true, 9, now() - 60))).await, Err(No::Unknown));
    assert_eq!(look(Ok((true, 9, now() + 60))).await, Err(No::Unknown));
    // Its clock was ahead and is set right after the first look: the second one counts.
    let looks = std::cell::Cell::new(0);
    let said = super::answer(witness.path(), good.clone(), now(), async |_, _| {
        looks.set(looks.get() + 1);
        let ahead = if looks.get() == 1 { 60 } else { 0 };
        Ok((true, 9, now() + ahead))
    });
    assert!(checked_at(&said.await.unwrap()) <= now());
    assert_eq!(looks.get(), 2);
}

/// Every field is covered by one of the two signatures, so a Home that lies in
/// one of them gets no look at the chain, or a look at the wrong wallet.
#[tokio::test]
async fn a_witness_refuses_a_question_that_is_not_whole() {
    let ((asker, asker_did), (other, other_did), (witness, _)) = (a_home(), a_home(), a_home());
    let key = wallet_key(1);
    let end = now() + 600;
    let good = question(asker.path(), yes_of(&key, &asker_did, end));
    let changed = |change: &dyn Fn(&mut Question)| {
        let mut question = good.clone();
        change(&mut question);
        question
    };
    let refused = [
        changed(&|it| it.holder = "holder:2".into()),
        changed(&|it| it.session = "session-2".into()),
        changed(&|it| it.nonce = hex::encode([6; 32])),
        changed(&|it| it.item.item_id = "8".into()),
        changed(&|it| it.item.chain = "local:test".into()),
        changed(&|it| it.yes.until += 1),
        changed(&|it| it.yes.home = other_did.clone()),
        changed(&|it| it.signature = "00".repeat(64)),
        changed(&|it| it.signature.clear()),
        // Not the Home that the wallet named.
        question(other.path(), yes_of(&key, &asker_did, end)),
        // Over, just over, and longer than anybody may say yes for.
        question(asker.path(), yes_of(&key, &asker_did, now() - 1)),
        question(asker.path(), yes_of(&key, &asker_did, now())),
        question(asker.path(), yes_of(&key, &asker_did, end + YES_SECONDS)),
    ];
    for (place, question) in refused.into_iter().enumerate() {
        let no = answer(witness.path(), question, now(), async |_, _| {
            panic!("question {place} must not reach the chain")
        });
        assert_eq!(no.await, Err(No::Invalid), "{place}");
    }

    // The yes for another item, and one that the Home signed itself: the look
    // is about whoever signed these words, never about the holder of the pass.
    let holder = address_of(&key);
    let mut elsewhere = yes_of(&key, &asker_did, end);
    elsewhere.signature = wallet_sign(&key, &yes_text("another item", &asker_did, end));
    let own = yes_of(&wallet_key(2), &asker_did, end);
    for yes in [elsewhere, own] {
        let question = question(asker.path(), yes);
        let no = answer(witness.path(), question, now(), async |_, wallet| {
            assert_ne!(wallet, holder);
            Ok((wallet == holder, 9, now()))
        });
        assert_eq!(no.await, Err(No::NotHeld));
    }
}

#[tokio::test]
async fn the_yes_of_a_wallet_is_for_one_wallet_one_home_and_a_time() {
    let (home, did) = a_home();
    let key = wallet_key(3);
    let item = item().canonical_item_id();
    let until = yes_until(now());
    let mut mine = Kept {
        person: "person:local:one".into(),
        item: item.clone(),
        address: address_of(&key),
        account_id: "account:1".into(),
        chain_namespace: "eip155:31337".into(),
        witness: "https://w.example".into(),
        home: did.clone(),
        until,
        request: Some("wallet-request:1".into()),
        signature: None,
    };
    let read = |person: &str| kept(home.path(), person, &item);
    assert_eq!(read(&mine.person).unwrap(), None);
    let address = mine.address.clone();
    assert_eq!(mine.yes(&address, &did, now()), None);
    mine.signature = Some(wallet_sign(&key, &mine.text()));
    keep(home.path(), &mine).unwrap();
    let found = read(&mine.person).unwrap().unwrap();
    assert_eq!(found, mine);
    assert_eq!(read("person:local:two").unwrap(), None);
    assert!(found
        .yes(&address.to_uppercase().replace("0X", "0x"), &did, now())
        .is_some());
    assert_eq!(found.yes(&address_of(&wallet_key(4)), &did, now()), None);
    assert_eq!(found.yes(&address, "did:key:other", now()), None);
    assert_eq!(found.yes(&address, &did, until - YES_LEFT), None);
    // What cannot be read is not "nothing".
    std::fs::write(place(home.path(), &mine.person, &item), b"{").unwrap();
    assert!(read(&mine.person).is_err());
}

/// One witness of the test, on this computer. `mood` says what it does.
const SAYS_YES: u8 = 0;
const SAYS_NO: u8 = 1;
const IS_DOWN: u8 = 2;
const SIGNS_ANOTHER_ANSWER: u8 = 3;
/// A gate on the way, or a Home that is no witness any more.
const IS_SHUT: u8 = 4;

struct Stand {
    home: tempfile::TempDir,
    mood: AtomicU8,
}

async fn stand(
    State(stand): State<Arc<Stand>>,
    Json(question): Json<Question>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let mood = stand.mood.load(Ordering::SeqCst);
    let look = async |_: AccessPolicy, _: String| Ok((mood != SAYS_NO, 9, now()));
    match answer(stand.home.path(), question, now(), look).await {
        _ if mood == IS_DOWN => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        _ if mood == IS_SHUT => StatusCode::FORBIDDEN.into_response(),
        Ok(mut said) => {
            said.block += u64::from(mood == SIGNS_ANOTHER_ANSWER);
            Json(Answer::Yes(said)).into_response()
        }
        Err(No::NotHeld) => Json(Answer::NotHeld).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn stands(count: usize) -> (Vec<Arc<Stand>>, Vec<AccessWitness>) {
    let (mut stands, mut witnesses) = (Vec::new(), Vec::new());
    for _ in 0..count {
        let (home, key) = a_home();
        let mood = AtomicU8::new(SAYS_YES);
        let one = Arc::new(Stand { home, mood });
        let app = Router::new()
            .route(WITNESS_PATH, post(stand))
            .with_state(one.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        stands.push(one);
        witnesses.push(AccessWitness { key, address });
    }
    (stands, witnesses)
}

#[tokio::test]
async fn home_needs_more_than_half_of_the_witnesses() {
    let (home, did) = a_home();
    let (stands, witnesses) = stands(3).await;
    let policy = AccessPolicy {
        witnesses,
        ..item()
    };
    let key = wallet_key(1);
    let asked = question(home.path(), yes_of(&key, &did, now() + 600));
    let try_with = async |moods: [u8; 3]| {
        for (stand, mood) in stands.iter().zip(moods) {
            stand.mood.store(mood, Ordering::SeqCst);
        }
        ask(home.path(), &policy, &asked).await
    };
    // The owner of this Home decides about every address.
    let refusal = try_with([SAYS_YES; 3]).await.unwrap_err();
    assert!(
        matches!(&refusal, AccessDenial::WebAccess(why) if why.contains("127.0.0.1")),
        "{refusal}"
    );
    let allow = Some(vec!["127.0.0.1".to_string()]);
    crate::set_carrier_www_policy(home.path(), true, allow).unwrap();

    for moods in [
        [SAYS_YES; 3],
        [SAYS_YES, IS_DOWN, SAYS_YES],
        [SAYS_NO, SAYS_YES, SAYS_YES],
        [SIGNS_ANOTHER_ANSWER, SAYS_YES, SAYS_YES],
    ] {
        let yes = try_with(moods).await.unwrap();
        let places: std::collections::BTreeSet<_> = yes.iter().map(|it| it.witness).collect();
        assert_eq!(places.len(), 2, "{moods:?}");
        assert!(
            places.iter().all(|place| moods[*place] == SAYS_YES),
            "{moods:?}"
        );
    }
    let unknown =
        |answer: &Result<_, AccessDenial>| matches!(answer, Err(AccessDenial::Unavailable(_)));
    for (moods, no) in [
        ([SAYS_NO, SAYS_NO, SAYS_NO], true),
        ([SAYS_NO, SAYS_YES, SAYS_NO], true),
        // One no and one that is silent is neither a yes nor a no.
        ([SAYS_NO, SAYS_YES, IS_DOWN], false),
        ([IS_DOWN, SAYS_YES, IS_DOWN], false),
        ([IS_DOWN; 3], false),
        // A closed door is not a no, however many there are.
        ([IS_SHUT; 3], false),
        (
            [SIGNS_ANOTHER_ANSWER, SAYS_YES, SIGNS_ANOTHER_ANSWER],
            false,
        ),
    ] {
        let answer = try_with(moods).await;
        assert_eq!(
            answer == Err(AccessDenial::OwnershipDenied),
            no,
            "{moods:?}"
        );
        assert_eq!(unknown(&answer), !no, "{moods:?}");
    }
}

fn signed_proof(seed: u8, change: impl FnOnce(&mut AccessProof)) -> (AccessProof, Vec<u8>) {
    use ed25519_dalek::Signer;
    let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
    let mut proof = AccessProof {
        item_id: "item".into(),
        holder_did: "holder".into(),
        block: 9,
        session: "session".into(),
        expires_at: 60,
        signer_did: crate::crypto::encode_signing_key_did(&key),
        nonce: vec![5; 32],
    };
    change(&mut proof);
    let signature = key.sign(&proof.canonical_bytes().unwrap()).to_bytes();
    (proof, signature.to_vec())
}

fn listed(seed: u8) -> AccessWitness {
    AccessWitness {
        key: signed_proof(seed, |_| {}).0.signer_did,
        address: format!("https://w{seed}.example"),
    }
}

fn counting(witnesses: &[AccessWitness]) -> WitnessCount<'_> {
    WitnessCount::new(WitnessQuestion {
        witnesses,
        item_id: "item",
        holder: "holder",
        session: "session",
        nonce: &[5; 32],
    })
}

#[test]
fn an_app_counts_more_than_half_of_its_witnesses_and_nobody_twice() {
    for size in MIN_WITNESSES..=MAX_WITNESSES {
        let witnesses: Vec<_> = (1..=size as u8).map(listed).collect();
        let mut count = counting(&witnesses);
        for seed in 1..=size {
            assert_eq!(count.enough(), seed > needed(size), "{seed} of {size}");
            let (proof, signature) = signed_proof(seed as u8, |_| {});
            for _ in 0..2 {
                count.add(&proof, &signature).unwrap();
            }
            assert_eq!(count.yes(), seed);
        }
    }
    // A list that no manifest may have is never enough.
    let one = listed(1);
    for list in [
        vec![],
        vec![one.clone()],
        vec![one.clone(), listed(2)],
        vec![one.clone(), one, listed(2)],
    ] {
        let mut count = counting(&list);
        for seed in [1, 2] {
            let (proof, signature) = signed_proof(seed, |_| {});
            let _ = count.add(&proof, &signature);
        }
        assert!(!count.enough(), "{list:?}");
    }
}

#[test]
fn an_app_counts_only_a_named_witness_and_only_for_its_own_question() {
    use AccessProofError::*;
    let witnesses = [listed(1), listed(2), listed(3)];
    let mut count = counting(&witnesses);
    let cases = [
        // Home, or anybody else, with a key of their own.
        (signed_proof(9, |_| {}), UntrustedSigner),
        (signed_proof(1, |it| it.nonce = vec![6; 32]), WrongNonce),
        (signed_proof(1, |it| it.item_id = "other".into()), WrongItem),
        (
            signed_proof(1, |it| it.holder_did = "other".into()),
            WrongHolder,
        ),
        (
            signed_proof(1, |it| it.session = "other".into()),
            WrongSession,
        ),
        // The name of a witness over the signature of somebody else.
        (
            signed_proof(9, |it| it.signer_did = witnesses[0].key.clone()),
            InvalidSignature,
        ),
    ];
    for ((proof, signature), why) in cases {
        assert_eq!(count.add(&proof, &signature), Err(why));
    }
    assert_eq!((count.yes(), count.enough()), (0, false));
}
