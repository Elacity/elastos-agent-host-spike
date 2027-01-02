//! Bytes that Home sealed before the step with the key had a place of its own, so
//! that Homes of before and after understand each other. The keys are 32 times 1
//! for the caller, 32 times 2 for the one who is called and for the reader of the
//! letter, and 32 times 7, 8 and 9 for those that are used once.

use aes_gcm::aead::Aead as _;
use aes_gcm::{Aes256Gcm, Nonce};
use ed25519_dalek::SigningKey;
use elastos_identity::Sealing;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use x25519_dalek::{PublicKey, StaticSecret};

use super::super::letter::{self, Letter};
use super::super::stream::{self, Arrived};
use super::super::{ciphers, keys_of};

const CALLER: &str = concat!(
    "7b226f70223a227365616c65642f31222c226b6579223a223133626534666561656166323034633766643333",
    "3538666339633030373231383831643137343237383132383232376563363734663337663766653937623664",
    "227d0a00000015a8e3b4c814acadec747d1db4afa361e1151b0e23b380000010d73313ea9b12db96e263ee9d",
    "b3f65a8f",
);
const ANSWER: &str = concat!(
    "0131d4ab6aceec961137917037936e60716fac573afe94d9da84a8020448dfc112000000180a5d7a9e6e8a34",
    "0948adcd66cd4e27456e57300ee7034b0a80000010081373a900b19ee44ef24297722cb2a5",
);
const LETTER_WORDS: &str = concat!(
    "8k0htP+XHFuS8g+SHtD96EA03F3OUjeT3zf3YcZL034GPLzIsGI9qQGYiiTcapSRjwlSr/XCGUZuTx/s71TOrqY0",
    "yiWgcqyD0Q+uIjDy7xRbQdvr48UPYkgGHzAAzFeOsYLvdAZUmzt5tLO3F1ZB9jKkuNq6UeLl2jkcSzdfyHAHn07s",
    "1ETvAWOztXcloYAy/S6hTL6rf4U/wDlYwx75/AhdEuOnJFmRz5+Lyzn41zaWLYyRRk9YnvPwQJhIvDNoqLiVN0z2",
    "mcewVb5mF5YrnDwMnSg8UCQdNqWb8gdtvgJw5VAW5oa5Yj9/Sh7BEutVIBAwj38Sx/aJhZboAiFdTzTFGcm7/zQs",
    "YzCqTgiU9Jg=",
);
const LETTER_KEY: &str = "V9tLNZ8jrl4Ubk4lEgVnBHIlBjSMFQwUdT0Mkz0E1CE=";
const REPLY: &str = "0F5vMYpOSzXR4nHhJ6WB/ODc/7GJ9OcJG9/W71RgXG1mwS25";

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn once(seed: u8) -> StaticSecret {
    StaticSecret::from([seed; 32])
}

fn shared(secret: &StaticSecret, public: &PublicKey) -> [u8; 32] {
    secret.diffie_hellman(public).to_bytes()
}

/// Falsifiers, each alone: in `keys_of`, put what is shared or what is agreed on in
/// another order, or name the wrong end first.
#[tokio::test]
async fn what_a_home_of_before_sealed_opens_as_it_did() {
    let (anna, ben) = (key(1), key(2));
    let recorded = hex::decode(CALLER).unwrap();
    let (mut near, far) = tokio::io::duplex(1 << 16);
    near.write_all(&recorded).await.unwrap();
    near.shutdown().await.unwrap();
    let (read, write) = tokio::io::split(far);
    let arrived = stream::answer(write, read, &ben, &anna.verifying_key()).await;
    let Ok(Arrived::Sealed(_, mut asked)) = arrived else {
        panic!("a sealed stream is opened as one");
    };
    let mut words = Vec::new();
    asked.read_to_end(&mut words).await.unwrap();
    assert_eq!(words, b"asked");

    // The answer, whose one-time keys are recorded too. Both ends get the same keys.
    let (seven, eight) = (once(7), once(8));
    let publics = [&seven, &eight].map(|secret| PublicKey::from(secret).to_bytes());
    let bens = PublicKey::from(ben.verifying_key().to_montgomery().to_bytes());
    let (first, both) = (
        shared(&seven, &bens),
        shared(&seven, &PublicKey::from(publics[1])),
    );
    let caller = [
        Sealing::Call {
            other: ben.verifying_key().as_bytes(),
            once: &publics[0],
            shared: &first,
        },
        Sealing::Answered {
            other: ben.verifying_key().as_bytes(),
            once: &publics[0],
            shared: &first,
            answer: &publics[1],
            both: &both,
        },
    ]
    .map(|what| keys_of(&anna, what).unwrap().to_vec())
    .concat();
    let annas = anna.verifying_key();
    let called = Sealing::Called {
        other: annas.as_bytes(),
        once: &publics[0],
        answer: &publics[1],
        both: &both,
    };
    assert_eq!(caller, *keys_of(&ben, called).unwrap());
    let [_, answers]: [Aes256Gcm; 2] = ciphers(&caller).unwrap();
    let recorded = hex::decode(ANSWER).unwrap();
    assert_eq!(recorded[1..33], publics[1]);
    // One frame: its length, and then the sealed words.
    let frame = &recorded[37..37 + recorded[36] as usize];
    let words = answers.decrypt(Nonce::from_slice(&[0; 12]), frame);
    assert_eq!(words.unwrap(), b"answered");

    let letter = serde_json::json!({"key": LETTER_KEY, "words": LETTER_WORDS});
    let letter: Letter = serde_json::from_value(letter).unwrap();
    let (words, answer) = letter::open(&ben, "call", &letter).unwrap();
    assert_eq!(words, b"for Ben");
    assert_eq!(answer.open(REPLY).unwrap(), b"from Ben");
}
