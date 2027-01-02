//! A small signed Profile that stands for the real one: the person's key signs
//! their name, the revision and the devices that may speak for them.
use ed25519_dalek::SigningKey;
use serde_json::{json, Value};

use super::{Profile, Signed};

const DOMAIN: &str = "example.plain-profile";

pub fn sign(person: &SigningKey, name: &str, revision: u64, devices: &[&SigningKey]) -> Value {
    let devices: Vec<_> = devices.iter().map(|device| id(device)).collect();
    let text = json!({ "name": name, "revision": revision, "devices": devices });
    sign_text(person, &text)
}

pub fn sign_text(person: &SigningKey, text: &Value) -> Value {
    json!(Signed::new(DOMAIN, text, person))
}

pub fn read(profile: &Value) -> Option<Profile> {
    let signed: Signed = serde_json::from_value(profile.clone()).ok()?;
    let text: Value = signed.open(DOMAIN)?;
    Some(Profile {
        person: signed.signer,
        name: text["name"].as_str()?.to_string(),
        key: text["key"].as_u64().unwrap_or_default(),
        revision: text["revision"].as_u64()?,
        signed_at: text["signed_at"].as_u64().unwrap_or_default(),
        devices: serde_json::from_value(text["devices"].clone()).ok()?,
    })
}

pub fn id(key: &SigningKey) -> String {
    elastos_identity::encode_signing_key_did(key)
}
