//! A member's key: what one person may do in one WebSpace, signed by its
//! operator. It is no secret. It names the person's public identity, and Home
//! checks that the person who asks has that identity.

use anyhow::{ensure, Context, Result};
use ed25519_dalek::SigningKey;
use elastos_webspace::{check_item, May};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::crypto;

const KEY_SCHEMA: &str = "elastos.webspace.key/v1";
const KEY_DOMAIN: &str = "elastos.webspace.key.v1";
const BACK_SCHEMA: &str = "elastos.webspace.taken-back/v1";
const BACK_DOMAIN: &str = "elastos.webspace.taken-back.v1";
pub(super) const MAX_BYTES: u64 = 64 * 1024;
const DAY: u64 = 24 * 60 * 60;
const LONGEST_DAYS: u64 = 366;
/// A key for every place of the WebSpace.
pub const EVERYWHERE: &str = "*";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberKey {
    schema: String,
    pub space: String,
    pub operator: String,
    pub id: String,
    /// The person's public identity.
    pub holder: String,
    pub name: String,
    pub places: Vec<String>,
    pub may: Vec<May>,
    pub from: u64,
    pub until: u64,
}

/// The keys that an operator has taken back. A higher number replaces a lower one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakenBack {
    schema: String,
    pub space: String,
    pub operator: String,
    pub number: u64,
    pub ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed<T> {
    payload: T,
    signature: String,
}

fn sign<T: Serialize>(key: &SigningKey, domain: &str, payload: T) -> Result<Vec<u8>> {
    let (signature, _) = crypto::domain_separated_sign(key, domain, &serde_json::to_vec(&payload)?);
    Ok(serde_json::to_vec_pretty(&Signed { payload, signature })?)
}

/// What `operator` of the payload signed. The payload is written again before
/// it is checked, so a file says one thing only.
fn opened<T>(bytes: &[u8], domain: &str, operator: impl Fn(&T) -> &str) -> Result<T>
where
    T: Serialize + DeserializeOwned,
{
    ensure!(bytes.len() as u64 <= MAX_BYTES, "this file is too large");
    let signed: Signed<T> = serde_json::from_slice(bytes).context("this file cannot be read")?;
    crypto::verify_domain_separated_signature(
        operator(&signed.payload),
        domain,
        &serde_json::to_vec(&signed.payload)?,
        &signed.signature,
    )
    .context("the signature is not the operator's")?;
    Ok(signed.payload)
}

/// What the operator writes on a key.
pub struct KeyFor<'a> {
    pub space: &'a str,
    pub holder: &'a str,
    pub name: &'a str,
    pub places: Vec<String>,
    pub may: Vec<May>,
    pub from: u64,
    pub days: u64,
}

impl MemberKey {
    /// A new key, as the file that the operator gives to the member.
    pub fn give(key: &SigningKey, wish: KeyFor<'_>) -> Result<(Self, Vec<u8>)> {
        let mut may = wish.may;
        may.sort();
        may.dedup();
        let made = Self {
            schema: KEY_SCHEMA.into(),
            space: wish.space.into(),
            operator: crypto::encode_signing_key_did(key),
            id: hex::encode(rand::random::<[u8; 8]>()),
            holder: wish.holder.into(),
            name: wish.name.into(),
            places: wish.places,
            may,
            from: wish.from,
            until: wish.from.saturating_add(wish.days.saturating_mul(DAY)),
        };
        made.check()?;
        let file = sign(key, KEY_DOMAIN, made.clone())?;
        Ok((made, file))
    }

    pub fn read(bytes: &[u8]) -> Result<Self> {
        let key: Self = opened(bytes, KEY_DOMAIN, |key: &Self| &key.operator)?;
        key.check()?;
        Ok(key)
    }

    fn check(&self) -> Result<()> {
        ensure!(self.schema == KEY_SCHEMA, "this is not a member's key");
        crypto::decode_did_key(&self.holder).context("a key names a person's public identity")?;
        check_item(&self.name).map_err(anyhow::Error::msg)?;
        ensure!(
            !self.name.contains('/') && self.name.chars().count() <= 40,
            "a member's name has at most 40 letters and no /"
        );
        ensure!(is_id(&self.id), "the key has no number");
        ensure!(
            (1..=32).contains(&self.places.len()) && !self.may.is_empty(),
            "a key names places and what to do there"
        );
        for place in &self.places {
            let named = place == EVERYWHERE || check_item(place).is_ok();
            ensure!(named, "a key names a place by its address");
        }
        ensure!(self.from < self.until, "the key ends before it begins");
        ensure!(
            self.until - self.from <= LONGEST_DAYS * DAY,
            "a key is good for at most {LONGEST_DAYS} days"
        );
        Ok(())
    }

    /// Whether the key is good at this place or at one above it.
    pub fn covers(&self, place: &str) -> bool {
        self.places.iter().any(|mine| {
            let rest = place.strip_prefix(mine.as_str());
            mine == EVERYWHERE || rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    pub fn is_good_at(&self, now: u64) -> bool {
        (self.from..self.until).contains(&now)
    }
}

impl TakenBack {
    /// The operator's next list, as a file for each Home that has the WebSpace.
    pub fn next(key: &SigningKey, space: &str, number: u64, ids: Vec<String>) -> Result<Vec<u8>> {
        let list = Self {
            schema: BACK_SCHEMA.into(),
            space: space.into(),
            operator: crypto::encode_signing_key_did(key),
            number,
            ids,
        };
        list.check()?;
        sign(key, BACK_DOMAIN, list)
    }

    /// Whether `bytes` are such a list, good or not.
    pub fn is_meant(bytes: &[u8]) -> bool {
        let file = serde_json::from_slice::<serde_json::Value>(bytes);
        file.is_ok_and(|file| file["payload"]["schema"] == BACK_SCHEMA)
    }

    pub fn read(bytes: &[u8]) -> Result<Self> {
        let list: Self = opened(bytes, BACK_DOMAIN, |list: &Self| &list.operator)?;
        list.check()?;
        Ok(list)
    }

    fn check(&self) -> Result<()> {
        ensure!(self.schema == BACK_SCHEMA, "this is not a list of keys");
        ensure!(self.ids.len() <= 512, "a list holds at most 512 keys");
        ensure!(self.ids.iter().all(|id| is_id(id)), "a key has no number");
        Ok(())
    }
}

fn is_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
