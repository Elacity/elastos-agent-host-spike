//! Letters that wait for people at the meeting point.
//!
//! A person who is asked for the first time has no Home that the asking one
//! knows. The request, and its answer, wait at the meeting point that both
//! know. There it lies as a letter: the meeting point sees which Home left it
//! and for whom, and not who asks, under which name, or what the answer is.
//! Only a device that the person's signed Profile authorizes gets it.
//!
//! Letters are kept in memory for a day at most, as requests always were.

use std::sync::Mutex;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::letter::{self, Letter};
use crate::collaboration_contact_store::CollaborationContactStore;

/// Leaves one letter, and asks for the letters of one Profile.
pub(crate) const LEAVE: &str = "leave_letter";
pub(crate) const TAKE: &str = "take_letters";

/// Whether an operation of the meeting point is one of these two. A Home
/// without the switch does not know them.
pub(crate) fn is_about_letters(operation: &str) -> bool {
    matches!(operation, LEAVE | TAKE)
}

pub(crate) const PURPOSE: &str = "contact";

/// A request holds one signed Profile, an answer two messages and a Profile.
const LONGEST: usize = 128 * 1024;
const KEPT_SECS: u64 = 24 * 60 * 60;
/// From one Home, for one person, and in all.
const FROM_ONE: usize = 16;
const FOR_ONE: usize = 16;
const IN_ALL: usize = 512;
const IN_ALL_BYTES: usize = 16 * 1024 * 1024;
/// From one Home for the same person. An older one makes room.
const FOR_THE_SAME: usize = 4;
/// New letters of one Home in a minute.
const IN_A_MINUTE: usize = 8;

struct Kept {
    id: String,
    from: String,
    to: String,
    letter: Letter,
    bytes: usize,
    since: u64,
}

#[derive(Default)]
struct Letters {
    kept: Vec<Kept>,
    /// Who left a letter, and when, in the last minute.
    left: Vec<(String, u64)>,
}

#[derive(Default)]
pub(crate) struct Letterbox(Mutex<Letters>);

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeaveLetter {
    pub(crate) op: String,
    pub(crate) to: String,
    pub(crate) letter: Letter,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TakeLetters {
    pub(crate) op: String,
    /// The signed question of a device of this Profile.
    pub(crate) poll: String,
    /// Letters this Home has dealt with.
    pub(crate) done: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WaitingLetter {
    pub(crate) id: String,
    pub(crate) letter: Letter,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TakenLetters {
    pub(crate) status: String,
    pub(crate) letters: Vec<WaitingLetter>,
    pub(crate) relay_epoch: String,
}

fn id_of(to: &str, letter: &Letter) -> String {
    let mut id = Sha256::new();
    id.update(to);
    id.update(serde_json::to_vec(letter).unwrap_or_default());
    hex::encode(id.finalize())
}

impl Letterbox {
    /// Keeps a letter of the Home `from`. The same letter again changes nothing.
    pub(crate) fn leave(
        &self,
        from: &str,
        left: LeaveLetter,
        now: u64,
    ) -> Result<(), &'static str> {
        let LeaveLetter { to, letter, .. } = left;
        if !to.starts_with("did:key:z") || crate::crypto::decode_did_key(&to).is_err() {
            return Err("this letter is for nobody");
        }
        let bytes = serde_json::to_vec(&letter).map_or(usize::MAX, |bytes| bytes.len());
        if bytes > LONGEST {
            return Err("this letter is too long");
        }
        let id = id_of(&to, &letter);
        let mut letters = self.0.lock().map_err(|_| "letters are not available")?;
        letters.clear_out(now);
        if letters.kept.iter().any(|kept| kept.id == id) {
            return Ok(());
        }
        if letters.left.iter().filter(|(home, _)| home == from).count() >= IN_A_MINUTE {
            return Err("too many letters in one minute");
        }
        let same = |kept: &Kept| kept.from == from && kept.to == to;
        if letters.kept.iter().filter(|kept| same(kept)).count() >= FOR_THE_SAME {
            if let Some(oldest) = letters.kept.iter().position(same) {
                letters.kept.remove(oldest);
            }
        }
        let count =
            |which: &dyn Fn(&Kept) -> bool| letters.kept.iter().filter(|k| which(k)).count();
        if count(&|kept| kept.from == from) >= FROM_ONE {
            return Err("this Home has too many letters waiting");
        }
        if count(&|kept| kept.to == to) >= FOR_ONE {
            return Err("too many letters wait for this person");
        }
        let all: usize = letters.kept.iter().map(|kept| kept.bytes).sum();
        if letters.kept.len() >= IN_ALL || all + bytes > IN_ALL_BYTES {
            return Err("no room for another letter");
        }
        letters.left.push((from.to_string(), now));
        letters.kept.push(Kept {
            id,
            from: from.to_string(),
            to,
            letter,
            bytes,
            since: now,
        });
        Ok(())
    }

    /// The letters for a person whose device asked, without those it is done
    /// with. They stay until the person's Home says so, or their day is over.
    pub(crate) fn take(&self, person: &str, done: &[String], now: u64) -> Vec<WaitingLetter> {
        let Ok(mut letters) = self.0.lock() else {
            return Vec::new();
        };
        letters.clear_out(now);
        letters
            .kept
            .retain(|kept| kept.to != person || !done.contains(&kept.id));
        let waiting = letters.kept.iter().filter(|kept| kept.to == person);
        waiting
            .map(|kept| WaitingLetter {
                id: kept.id.clone(),
                letter: kept.letter.clone(),
            })
            .collect()
    }
}

impl Letters {
    fn clear_out(&mut self, now: u64) {
        self.kept.retain(|kept| now < kept.since + KEPT_SECS);
        self.left.retain(|(_, at)| now < at + 60);
    }
}

/// What a letter at the meeting point says. The bytes are the signed messages
/// that would otherwise lie there readably.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ContactLetter {
    Request(Vec<u8>),
    Decision {
        receipt: Vec<u8>,
        recipient_profile: Vec<u8>,
    },
}

impl ContactLetter {
    /// Seals it for the person `to` with `key_did`, the key that is theirs now.
    pub(crate) fn seal(&self, to: &str, key_did: &str) -> anyhow::Result<Value> {
        let words = match self {
            Self::Request(request) => json!({"request": STANDARD.encode(request)}),
            Self::Decision {
                receipt,
                recipient_profile,
            } => json!({
                "receipt": STANDARD.encode(receipt),
                "recipient_profile": STANDARD.encode(recipient_profile),
            }),
        };
        let key = crate::crypto::decode_did_key(key_did)?;
        let (letter, _) = letter::seal(&key, PURPOSE, &serde_json::to_vec(&words)?)?;
        Ok(serde_json::to_value(LeaveLetter {
            op: LEAVE.to_string(),
            to: to.to_string(),
            letter,
        })?)
    }

    /// Opens a letter with the key of the person whose contacts these are.
    /// Nothing means that it says nothing to them and never will. An error means
    /// that nobody could look, so the letter stays where it is.
    pub(crate) fn open(
        store: &CollaborationContactStore,
        letter: &Letter,
    ) -> anyhow::Result<Option<Self>> {
        let opened = crate::collaboration_profile_authority::with_profile_key(
            store.data_root(),
            store.principal_id(),
            store.localhost_root(),
            |key| letter::open_as(key, PURPOSE, letter),
        )??;
        Ok(opened.ok().and_then(|(words, _)| Self::read(&words)))
    }

    fn read(words: &[u8]) -> Option<Self> {
        let words: Value = serde_json::from_slice(words).ok()?;
        let bytes = |field: &str| {
            words[field]
                .as_str()
                .and_then(|text| STANDARD.decode(text).ok())
        };
        match (
            bytes("request"),
            bytes("receipt"),
            bytes("recipient_profile"),
        ) {
            (Some(request), None, None) => Some(Self::Request(request)),
            (None, Some(receipt), Some(recipient_profile)) => Some(Self::Decision {
                receipt,
                recipient_profile,
            }),
            _ => None,
        }
    }
}
