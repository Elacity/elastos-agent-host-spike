//! What the keeper hands out in the place of a key, and where it stands in the
//! records of Home.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use anyhow::Result;
use ed25519_dalek::SigningKey;
use elastos_runtime::auth::RecoveryKitV1;
use serde_json::Value;
use zeroize::Zeroizing;

use super::token::{self, Kind, Life, Mint};
use super::FileName;
use crate::auth::{self, recovery_archive_custody};
use crate::home_key_custody::HomeKeyVault;

/// How long a secret stays that a person brought along, or that is not under the
/// passphrase.
const SHORT_LIFE_SECS: u64 = 15 * 60;
/// Files of a person that hold a signing key, and where it stands in them.
const KEY_FILES: [(&str, &str); 2] = [
    (
        "/.AppData/ElastOS/Profile/profile-authority.json",
        "profile_signing_seed_hex",
    ),
    (
        "/.AppData/ElastOS/Agent/signing-key.json",
        "signing_seed_hex",
    ),
];

/// Where a key of the Wallet stands in a Kit.
const WALLET_KEY: &str = "private_key_hex";

/// What the field of this name holds in a record of Home. In every other field a
/// text is what somebody wrote, whatever it looks like.
fn secret_in(field: &str) -> Option<Kind> {
    match field {
        "recovery_phrase" => Some(Kind::Phrase),
        WALLET_KEY => Some(Kind::Coin),
        field => KEY_FILES
            .iter()
            .any(|(_, name)| *name == field)
            .then_some(Kind::Seed),
    }
}

/// Opened Homes: the one that everybody uses, and those that are still checked.
#[derive(Default)]
pub(super) struct Vaults {
    pub(super) published: Option<u64>,
    pub(super) waiting: HashMap<u64, HomeKeyVault>,
}

/// What makes tokens, and what knows which of them still live.
pub(super) struct Secrets {
    data_dir: PathBuf,
    pub(super) mint: Mint,
    vaults: Mutex<Vaults>,
}

impl Secrets {
    pub(super) fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            mint: Mint::new(),
            vaults: Mutex::default(),
        }
    }

    pub(super) fn vaults(&self) -> MutexGuard<'_, Vaults> {
        self.vaults
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn lives(&self, life: Life) -> bool {
        match life {
            Life::Until(second) => auth::now_ts() < second,
            // The key as an older version wrote it, while there is no other.
            Life::Vault(0) => recovery_archive_custody::has_no_passphrase(&self.data_dir),
            Life::Vault(vault) => {
                let vaults = self.vaults();
                vaults.published == Some(vault) || vaults.waiting.contains_key(&vault)
            }
        }
    }

    pub(super) fn open(
        &self,
        kind: Kind,
        token: &str,
    ) -> Result<(String, Life, Zeroizing<Vec<u8>>)> {
        self.mint.open(kind, token, |life| self.lives(life))
    }

    pub(super) fn seed_token(&self, seed: &[u8; 32], life: Life) -> Result<(String, String)> {
        let name = elastos_identity::encode_signing_key_did(&SigningKey::from_bytes(seed));
        let token = self.mint.make(Kind::Seed, life, &name, seed)?;
        Ok((token, name))
    }

    /// The word for a signing key that stands in a file as hex.
    pub(super) fn seed_text(&self, text: &str, life: Life) -> Result<String> {
        let mut seed = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(text, seed.as_mut_slice())
            .map_err(|_| anyhow::anyhow!("the key file has no key"))?;
        Ok(self.seed_token(&seed, life)?.0)
    }

    /// Puts the word for the phrase in its place.
    pub(super) fn keep_phrase(&self, kit: &mut RecoveryKitV1, life: Life) -> Result<()> {
        if token::from_phrase(&kit.recovery_phrase).is_none() {
            let phrase = Zeroizing::new(std::mem::take(&mut kit.recovery_phrase));
            kit.recovery_phrase = self.phrase_text(&phrase, &kit.data_key_id, life)?;
        }
        Ok(())
    }

    fn phrase_text(&self, phrase: &str, name: &str, life: Life) -> Result<String> {
        let token = self
            .mint
            .make(Kind::Phrase, life, name, phrase.as_bytes())?;
        Ok(token::as_phrase(&token))
    }

    /// Puts the phrase back. `None`: it was there already.
    pub(super) fn fill_phrase(&self, kit: &mut RecoveryKitV1) -> Result<Option<Life>> {
        let Some(word) = token::from_phrase(&kit.recovery_phrase) else {
            return Ok(None);
        };
        let (_, life, phrase) = self.open(Kind::Phrase, &word)?;
        kit.recovery_phrase = std::str::from_utf8(&phrase)?.to_string();
        Ok(Some(life))
    }

    /// Puts the secrets of this keeper back into the fields of a record that have
    /// one.
    pub(super) fn fill(&self, record: &mut Value) -> Result<()> {
        match record {
            Value::Array(items) => items.iter_mut().try_for_each(|item| self.fill(item)),
            Value::Object(fields) => {
                fields
                    .iter_mut()
                    .try_for_each(|(name, field)| match secret_in(name) {
                        Some(kind) => self.fill_field(kind, field),
                        None => self.fill(field),
                    })
            }
            _ => Ok(()),
        }
    }

    /// The same for one field. A secret that stands there already stays.
    pub(super) fn fill_field(&self, kind: Kind, field: &mut Value) -> Result<()> {
        let Value::String(text) = field else {
            return self.fill(field);
        };
        let word = match kind {
            Kind::Phrase => token::from_phrase(text),
            _ => token::is_token(text).then(|| text.clone()),
        };
        if let Some(word) = word {
            let (_, _, secret) = self.open(kind, &word)?;
            *text = match kind {
                Kind::Seed => hex::encode(secret.as_slice()),
                _ => std::str::from_utf8(&secret)?.to_string(),
            };
        }
        Ok(())
    }

    fn coin_text(&self, key: &str) -> Result<String> {
        self.mint
            .make(Kind::Coin, short_life(), "coin", key.as_bytes())
    }

    /// Takes the keys out of what the Wallet gives for a person's Kit.
    pub(super) fn keep_wallet_keys(&self, record: &mut Value) -> Result<()> {
        match record {
            Value::Array(items) => items
                .iter_mut()
                .try_for_each(|item| self.keep_wallet_keys(item)),
            Value::Object(fields) => fields.iter_mut().try_for_each(|(name, field)| {
                match (name.as_str(), field.as_str()) {
                    ("private_key_hex", Some(key)) => {
                        *field = Value::String(self.coin_text(key)?);
                        Ok(())
                    }
                    _ => self.keep_wallet_keys(field),
                }
            }),
            _ => Ok(()),
        }
    }

    /// Puts them back for the Wallet, which gets them from a person's Kit. False: none
    /// was only named.
    pub(super) fn fill_wallet_keys(&self, record: &mut Value) -> Result<bool> {
        let mut any = false;
        match record {
            Value::Array(items) => {
                for item in items {
                    any |= self.fill_wallet_keys(item)?;
                }
            }
            Value::Object(fields) => {
                for (name, field) in fields {
                    let named = field.as_str().filter(|text| {
                        name == "private_key_hex" && token::is_kind(text, Kind::Coin)
                    });
                    if let Some(word) = named {
                        let (_, _, key) = self.open(Kind::Coin, word)?;
                        *field = Value::String(std::str::from_utf8(&key)?.to_string());
                        any = true;
                    } else {
                        any |= self.fill_wallet_keys(field)?;
                    }
                }
            }
            _ => {}
        }
        Ok(any)
    }

    /// Takes the secrets out of a record that a person brought.
    pub(super) fn keep_secrets(&self, record: &mut Value) -> Result<()> {
        match record {
            Value::Array(items) => items
                .iter_mut()
                .try_for_each(|item| self.keep_secrets(item)),
            Value::Object(fields) => {
                let name = fields
                    .get("data_key_id")
                    .and_then(Value::as_str)
                    .unwrap_or("pdek:unknown")
                    .to_string();
                for (field, value) in fields.iter_mut() {
                    let kept = match (field.as_str(), value.as_str()) {
                        ("recovery_phrase", Some(phrase))
                            if token::from_phrase(phrase).is_none() =>
                        {
                            self.phrase_text(phrase, &name, short_life())?
                        }
                        (WALLET_KEY, Some(key)) if !token::is_token(key) => self.coin_text(key)?,
                        (field, Some(seed))
                            if KEY_FILES.iter().any(|(_, name)| *name == field)
                                && !token::is_token(seed) =>
                        {
                            self.seed_text(seed, short_life())?
                        }
                        _ => {
                            self.keep_secrets(value)?;
                            continue;
                        }
                    };
                    *value = Value::String(kept);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

pub(super) fn short_life() -> Life {
    Life::Until(auth::now_ts().saturating_add(SHORT_LIFE_SECS))
}

/// The key of an agent after an exchange has a file of its own, by its number.
fn is_exchanged_agent_key(place: &str) -> bool {
    place
        .strip_prefix("/.AppData/ElastOS/Agent/signing-key-")
        .and_then(|rest| rest.strip_suffix(".json"))
        .is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// Where the signing key stands, when this file holds one.
pub(super) fn key_field(file: &FileName) -> Option<&'static str> {
    let place = file.object_uri.strip_prefix(&file.localhost_root)?;
    if is_exchanged_agent_key(place) {
        return Some(KEY_FILES[1].1);
    }
    KEY_FILES
        .iter()
        .find(|(name, _)| *name == place)
        .map(|(_, field)| *field)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key file that this list does not know would be written with the keeper's
    /// word in it, and the key would be gone with the next start.
    #[test]
    fn the_key_of_an_agent_has_a_place_after_each_exchange() {
        let field = |place: &str| {
            key_field(&FileName {
                principal_id: "agent:v2:one".into(),
                localhost_root: "localhost://UsersAI/one".into(),
                object_uri: format!("localhost://UsersAI/one/.AppData/ElastOS/Agent/{place}"),
                data_key_id: String::new(),
            })
        };
        for place in [
            "signing-key.json",
            "signing-key-1.json",
            "signing-key-27.json",
        ] {
            assert_eq!(field(place), Some("signing_seed_hex"), "{place}");
        }
        for place in [
            "signing-key-.json",
            "signing-key-a.json",
            "signing-key-1.txt",
            "notes.json",
        ] {
            assert_eq!(field(place), None, "{place}");
        }
    }
}
