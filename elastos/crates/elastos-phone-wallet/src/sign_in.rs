//! How Home shows the relay service who is calling: a key of its own, made for
//! this and used for nothing else.

use crate::seal::Key;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::Serialize;

pub(crate) const RELAY: &str = "wss://relay.walletconnect.org";
const ONE_DAY: u64 = 86_400;

#[derive(Serialize)]
struct Claims<'a> {
    iss: String,
    sub: &'a str,
    aud: &'a str,
    iat: u64,
    exp: u64,
}

/// A signed token for one line. `None` only if the key itself cannot be used.
pub(crate) fn token(seed: &Key, subject: &str, audience: &str, issued_at: u64) -> Option<String> {
    let pair = Ed25519KeyPair::from_seed_unchecked(seed.bytes()).ok()?;
    // did:key: base58 over the mark of an Ed25519 key and the key.
    let named = [&[0xed, 0x01], pair.public_key().as_ref()].concat();
    let claims = serde_json::to_vec(&Claims {
        iss: format!("did:key:z{}", bs58::encode(named).into_string()),
        sub: subject,
        aud: audience,
        iat: issued_at,
        exp: issued_at.saturating_add(ONE_DAY),
    })
    .ok()?;
    let signed = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let signature = URL_SAFE_NO_PAD.encode(pair.sign(signed.as_bytes()));
    Some(format!("{signed}.{signature}"))
}
