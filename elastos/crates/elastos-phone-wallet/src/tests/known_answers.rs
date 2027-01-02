//! The published test data. Keys and envelopes: walletconnect-monorepo, release
//! 2.10.0, `packages/utils/test/crypto.spec.ts` and `shared/values.ts` (Apache
//! 2.0). Sign-in: walletconnect-utils, `relay/relay-auth/test/shared/values.ts`
//! (MIT). The texts: `elastos/vendor/iroh-base/LICENSE-APACHE` is Apache 2.0, and
//! `capsules/wallet-walletconnect/vendor/LICENSES.txt` has the MIT licence of relay-auth.

use crate::seal::{agree, open, public_of, seal, Key};
use crate::sign_in;
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};

const A_PRIVATE: &str = "1fb63fca5c6ac731246f2f069d3bc2454345d5208254aa8ea7bffc6d110c8862";
const A_PUBLIC: &str = "ff7a7d5767c362b0a17ad92299ebdb7831dcbd9a56959c01368c7404543b3342";
const B_PRIVATE: &str = "36bf507903537de91f5e573666eaa69b1fa313974f23b2b59645f20fea505854";
const B_PUBLIC: &str = "590c2c627be7af08597091ff80dd41f7fa28acd10ef7191d7e830e116d3a186a";
const SHARED: &str = "9c87e48e69b33a613907515bcd5b1b4cc10bbaf15167b19804b00f0a9217e607";
const SHARED_HASHED: &str = "a492906ccc809a411bb53a84572b57329375378c6ad7566f3e1c688200123e77";
const SYM: &str = "0653ca620c7b4990392e1c53c4a51c14a2840cd20f0f1524cf435b17b6fe988c";
const WORDS: &str = r#"{"id":1,"jsonrpc":"2.0","method":"test_method","params":{}}"#;
const NONCE: &[u8; 12] = b"qwecfaasdads";
const TYPE_0: &str = "AHF3ZWNmYWFzZGFkc3paHoQ96/mLAdanVxi17icRXq+jyrqXA8ocVgGmryQZBFMg+uwgc8yLa43EOeY+IWEv84g8hn4L3Ncsgz6397sgNKnsNcL7A9k3Mg==";
const TYPE_0_URL: &str = "AHF3ZWNmYWFzZGFkc3paHoQ96_mLAdanVxi17icRXq-jyrqXA8ocVgGmryQZBFMg-uwgc8yLa43EOeY-IWEv84g8hn4L3Ncsgz6397sgNKnsNcL7A9k3Mg";
const TYPE_1: &str = "Af96fVdnw2KwoXrZIpnr23gx3L2aVpWcATaMdARUOzNCcXdlY2ZhYXNkYWRzeloehD3r+YsB1qdXGLXuJxFer6PKupcDyhxWAaavJBkEUyD67CBzzItrjcQ55j4hYS/ziDyGfgvc1yyDPrf3uyA0qew1wvsD2Tcy";
const TYPE_2_URL: &str =
    "AnsiaWQiOjEsImpzb25ycGMiOiIyLjAiLCJtZXRob2QiOiJ0ZXN0X21ldGhvZCIsInBhcmFtcyI6e319";

fn bytes(hex: &str) -> [u8; 32] {
    hex::decode(hex).unwrap().try_into().unwrap()
}
fn key(hex: &str) -> Key {
    Key::from_bytes(bytes(hex))
}

#[test]
fn both_ends_reach_the_published_key() {
    assert_eq!(hex::encode(public_of(&key(A_PRIVATE))), A_PUBLIC);
    assert_eq!(hex::encode(public_of(&key(B_PRIVATE))), B_PUBLIC);
    for (private, public) in [(A_PRIVATE, B_PUBLIC), (B_PRIVATE, A_PUBLIC)] {
        let shared = agree(&key(private), &bytes(public)).expect("two real ends agree");
        assert_eq!(hex::encode(shared.bytes()), SYM);
    }
}

#[test]
fn a_public_key_that_gives_everybody_the_same_secret_is_refused() {
    let mut one = [0; 32];
    one[0] = 1;
    // The published pair first, so that a function that always refuses does not pass.
    assert!(agree(&key(A_PRIVATE), &bytes(B_PUBLIC)).is_some());
    assert!(agree(&key(A_PRIVATE), &[0; 32]).is_none());
    assert!(agree(&key(A_PRIVATE), &one).is_none());
}

#[test]
fn a_topic_is_the_published_hash_of_its_key() {
    assert_eq!(key(SHARED).topic(), SHARED_HASHED);
}

#[test]
fn the_published_envelope_is_made_and_opened() {
    assert_eq!(
        seal(&key(SYM), *NONCE, WORDS.as_bytes()).as_deref(),
        Some(TYPE_0)
    );
    assert_eq!(open(&key(SYM), TYPE_0).as_deref(), Some(WORDS.as_bytes()));
}

#[test]
fn every_changed_bit_and_every_cut_is_refused() {
    let whole = STANDARD.decode(TYPE_0).unwrap();
    assert!(open(&key(SYM), TYPE_0).is_some());
    for at in 0..whole.len() {
        for bit in 0..8 {
            let mut changed = whole.clone();
            changed[at] ^= 1 << bit;
            assert!(
                open(&key(SYM), &STANDARD.encode(&changed)).is_none(),
                "byte {at}, bit {bit}"
            );
        }
        assert!(
            open(&key(SYM), &STANDARD.encode(&whole[..at])).is_none(),
            "cut at {at}"
        );
    }
    // The same in the text itself: no second spelling of an envelope counts.
    for at in 0..TYPE_0.len() {
        for other in ["A", "B", "z", "0", "+", "/", "=", " ", "\n", "-"] {
            if &TYPE_0[at..=at] != other {
                let changed = format!("{}{other}{}", &TYPE_0[..at], &TYPE_0[at + 1..]);
                assert!(open(&key(SYM), &changed).is_none(), "{other:?} at {at}");
            }
        }
    }
    let longer = [whole.as_slice(), &[0]].concat();
    assert!(open(&key(SYM), &STANDARD.encode(longer)).is_none());
    assert!(open(&key(SHARED), TYPE_0).is_none(), "another key");
}

#[test]
fn only_the_one_kind_of_envelope_that_a_phone_sends_home_is_opened() {
    // Type 1 is sealed with the right key and names another end; type 2 is not
    // sealed at all; the last is type 0 in the spelling for web addresses.
    let bare = STANDARD.encode(URL_SAFE_NO_PAD.decode(TYPE_2_URL).unwrap());
    assert!(open(&key(SYM), TYPE_0).is_some());
    for other in [TYPE_1, &bare, TYPE_2_URL, TYPE_0_URL, ""] {
        assert!(open(&key(SYM), other).is_none(), "{other}");
    }
}

#[test]
fn the_sign_in_at_the_relay_service_is_the_published_one() {
    let token = sign_in::token(
        &key("58e0254c211b858ef7896b00e3f36beeb13d568d47c6031c4218b87718061295"),
        "c479fe5dc464e771e78b193d239a65b58d278cad1c34bfb0b5716e5bb514928e",
        "wss://relay.walletconnect.com",
        1_656_910_097,
    );
    assert_eq!(
        token.unwrap(),
        concat!(
            "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9.",
            "eyJpc3MiOiJkaWQ6a2V5Ono2TWtvZEhad25lVlJTaHRhTGY4SktZa3hwREdwMXZHWm5wR21kQnBYOE0yZXh4SCIsInN1YiI6ImM0NzlmZTVkYzQ2NGU3NzFlNzhiMTkzZDIzOWE2NWI1OGQyNzhjYWQxYzM0YmZiMGI1NzE2ZTViYjUxNDkyOGUiLCJhdWQiOiJ3c3M6Ly9yZWxheS53YWxsZXRjb25uZWN0LmNvbSIsImlhdCI6MTY1NjkxMDA5NywiZXhwIjoxNjU2OTk2NDk3fQ.",
            "bAKl1swvwqqV_FgwvD4Bx3Yp987B9gTpZctyBviA-EkAuWc8iI8SyokOjkv9GJESgid4U8Tf2foCgrQp2qrxBA"
        )
    );
}
