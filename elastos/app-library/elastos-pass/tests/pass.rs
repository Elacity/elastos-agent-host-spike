//! What the app believes of an answer about its pass, and what it does not.
use ed25519_dalek::{Signer, SigningKey};
use elastos_capsule_os::fake::{drive, FakeHost};
use elastos_capsule_os::HostError;
use elastos_capsule_os::PassProof;
use elastos_common::access_proof::encode_did_key_ed25519;
use elastos_common::access_proof::AccessProof;
use elastos_pass::Pass;

const MANIFEST: &str = r#"{"name": "a", "access":
    {"chain": "local-test", "contract": "0xab", "item_id": "7"}}"#;
const NONCE: [u8; 32] = [9; 32];

fn key(seed: u8) -> (SigningKey, String) {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let did = encode_did_key_ed25519(key.verifying_key().as_bytes()).unwrap();
    (key, did)
}

fn signed(key: &SigningKey, mut answer: PassProof) -> PassProof {
    let proof = AccessProof {
        item_id: answer.item_id.clone(),
        holder_did: answer.holder.clone(),
        block: answer.block,
        session: answer.session.clone(),
        expires_at: answer.expires_at,
        signer_did: answer.signer_did.clone(),
        nonce: answer.nonce.clone(),
    };
    let signature = key.sign(&proof.canonical_bytes().unwrap());
    answer.signature = signature.to_bytes().to_vec();
    answer
}

fn home(did: &str) -> FakeHost {
    let mut home = FakeHost::new();
    home.random = NONCE.to_vec();
    home.identity.device = Some(did.into());
    home.identity.principal = Some("person:a".into());
    home.identity.session = "session-1".into();
    home.pass_holder = "holder:a".into();
    home
}

fn good(did: &str) -> PassProof {
    PassProof {
        item_id: "local-test:0xab:7".into(),
        holder: "holder:a".into(),
        block: 44,
        session: "session-1".into(),
        nonce: NONCE.to_vec(),
        expires_at: 1_060,
        checked_at: 1_000,
        signer_did: did.into(),
        signature: Vec::new(),
    }
}

#[test]
fn mixed_case_contract_names_the_same_pass_as_in_home() {
    let manifest = r#"{"access":{"chain":"base-mainnet",
        "contract":"0x1431CF1924654df027D9D7184a9E721b42A10ce4","item_id":"7"}}"#;
    let mut file: serde_json::Value = serde_json::from_str(manifest).unwrap();
    let policy: elastos_common::AccessPolicy =
        serde_json::from_value(file["access"].take()).unwrap();
    file["access"] = serde_json::to_value(policy).unwrap();
    assert_eq!(
        Pass::of(manifest).unwrap(),
        Pass::of(&file.to_string()).unwrap()
    );
}

#[test]
fn only_homes_own_answer_to_this_question_opens_the_app() {
    let (key_of_home, did) = key(1);
    let (other_key, other_did) = key(2);
    let pass = Pass::of(MANIFEST).unwrap();
    let told = |answer: PassProof| {
        let mut home = home(&did);
        home.passes.push_back(Ok(answer));
        drive(pass.check(&mut home)).map_err(|error| error.to_string())
    };
    let ours = |change: fn(&mut PassProof)| {
        let mut answer = good(&did);
        change(&mut answer);
        told(signed(&key_of_home, answer))
    };
    assert_eq!(ours(|_| {}), Ok(()));
    for (change, why) in [
        (
            (|it| it.item_id = "local-test:0xab:8".into()) as fn(&mut PassProof),
            "item",
        ),
        (|it| it.holder = "holder:b".into(), "holder"),
        (|it| it.session = "session-2".into(), "session"),
        (|it| it.nonce = vec![8; 32], "nonce"),
        (|it| it.expires_at = 1_061, "too long"),
        (|it| it.expires_at = 1_000, "expired"),
    ] {
        let said = ours(change).unwrap_err();
        assert!(said.contains(why), "{why}: {said}");
    }
    // Another Home, another key under this Home's name, and no signature.
    let foreign = told(signed(&other_key, good(&other_did))).unwrap_err();
    assert!(foreign.contains("trusted signer"), "{foreign}");
    for answer in [signed(&other_key, good(&did)), good(&did)] {
        let said = told(answer).unwrap_err();
        assert!(said.contains("signature"), "{said}");
    }
}

#[test]
fn no_answer_and_nobody_signed_in_keep_the_app_closed() {
    let (key_of_home, did) = key(1);
    let pass = Pass::of(MANIFEST).unwrap();
    let mut home = home(&did);
    let said = drive(pass.check(&mut home)).unwrap_err();
    assert!(matches!(said, HostError::Denied(_)), "{said}");
    let late = HostError::Unavailable("the chain did not answer".into());
    home.passes.push_back(Err(late.clone()));
    assert_eq!(drive(pass.check(&mut home)), Err(late));
    home.passes.push_back(Ok(signed(&key_of_home, good(&did))));
    home.identity.principal = None;
    assert!(drive(pass.check(&mut home)).is_err());
    assert_eq!(home.passes.len(), 1, "it did not even ask");
}

#[test]
fn an_app_that_names_no_item_never_opens() {
    for manifest in [
        "",
        "{}",
        r#"{"access": {}}"#,
        r#"{"access": {"chain": "c", "contract": "0xab"}}"#,
        r#"{"access": {"chain": "c", "contract": "0xab", "item_id": ""}}"#,
        r#"{"access": {"chain": "c:0xab", "contract": "7", "item_id": "8"}}"#,
    ] {
        assert!(Pass::of(manifest).is_err(), "{manifest}");
    }
}
