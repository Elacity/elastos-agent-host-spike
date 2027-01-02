//! What is signed, by whom, and what Home believes of it.

use ed25519_dalek::{Signature, Signer as _, SigningKey};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::{Answer, Authority, ElastosNumber, Refused};

const LINE_SCHEMA: &str = "elastos.number.line/v1";
const LINE_DOMAIN: &str = "elastos.number.line.v1";
const CARD_SCHEMA: &str = "elastos.number.card/v1";
const CARD_DOMAIN: &str = "elastos.number.card.v1";
const TEXT_MAX: usize = 2 * 1024;

/// How far the clocks of a person's device and of a book may differ.
pub const ASK_WINDOW_SECS: u64 = 600;
/// How long "I am here" holds.
pub const HERE_SECS: u64 = 3 * 24 * 3600;
/// How long a card holds. It is renewed whenever the person's device says "here".
pub const CARD_SECS: u64 = 366 * 24 * 3600;

/// A text and who signed exactly these bytes. The signature covers
/// `SHA-256(domain, 0, text)`, as everywhere in Home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signed {
    pub text: String,
    pub signature: String,
    pub signer: String,
}

/// The key behind a device's public name, wherever it is kept. Home can have its
/// keys in a process of their own, which signs only what it knows.
pub trait Signs {
    /// The `did:key` of the public half.
    fn name(&self) -> String;
    /// The signature over `text` in this domain, as hex. Empty when the keeper
    /// of the key did not sign, and then nobody believes the paper.
    fn signature(&self, domain: &str, text: &str) -> String;
}

impl Signs for SigningKey {
    fn name(&self) -> String {
        elastos_identity::encode_signing_key_did(self)
    }

    fn signature(&self, domain: &str, text: &str) -> String {
        hex::encode(self.sign(&digest(domain, text)).to_bytes())
    }
}

fn digest(domain: &str, text: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(domain.as_bytes());
    hash.update(b"\0");
    hash.update(text.as_bytes());
    hash.finalize().into()
}

impl Signed {
    pub fn new(domain: &str, value: &impl Serialize, key: &impl Signs) -> Self {
        let text = serde_json::to_string(value).expect("plain data serializes");
        Self {
            signature: key.signature(domain, &text),
            text,
            signer: key.name(),
        }
    }

    /// The value, when `signer` signed it for this domain.
    pub fn open<T: DeserializeOwned>(&self, domain: &str) -> Option<T> {
        if self.text.len() > TEXT_MAX {
            return None;
        }
        let key = elastos_identity::decode_did_key(&self.signer).ok()?;
        let signature = Signature::from_slice(&hex::decode(&self.signature).ok()?).ok()?;
        key.verify_strict(&digest(domain, &self.text), &signature)
            .ok()?;
        serde_json::from_str(&self.text).ok()
    }
}

/// What a person's device asks of a book, or tells it. `turn` is the last change
/// of the number that the device knows ([`Card::turn`]). A word that knows an
/// older one changes nothing, whatever the clocks say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Ask {
    /// A number for me. The one I have, if I have one. `again`: the number that
    /// I gave back, or that somebody passes on to me.
    Take {
        digits: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        again: Option<ElastosNumber>,
        #[serde(default)]
        turn: u64,
    },
    /// This device is where the owner of the number is, until then.
    Here {
        number: ElastosNumber,
        until: u64,
        #[serde(default)]
        turn: u64,
    },
    GiveBack {
        number: ElastosNumber,
        #[serde(default)]
        turn: u64,
    },
    /// This person may have my number. It stays mine until they take it.
    /// `to` is my own ID when I take the offer back.
    Pass {
        number: ElastosNumber,
        to: String,
        #[serde(default)]
        turn: u64,
    },
    Find {
        number: ElastosNumber,
    },
    /// What the book has of me. Another device of mine may have changed it.
    /// `number`: the one that this device has for mine.
    Mine {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<ElastosNumber>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    schema: String,
    /// The connection whose numbers are meant.
    pub connection: String,
    pub person: String,
    pub at: u64,
    pub ask: Ask,
}

/// The parts of a person's signed Profile that a number needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub person: String,
    pub name: String,
    /// How often the person has exchanged a stolen key for the one that signed it.
    pub key: u64,
    pub revision: u64,
    /// When the person signed it.
    pub signed_at: u64,
    pub devices: Vec<String>,
}

/// [`Profile::order`]
pub type Order = (u64, u64, u64);

impl Profile {
    /// Which of one person's Profiles is the newer one, as everywhere in Home:
    /// the one of the later key, then the later signed one, then the higher
    /// revision. Whoever stole an earlier key can sign any time and any revision.
    /// The revision alone does not tell, because a Recovery Kit goes on from the
    /// one it was saved with.
    pub fn order(&self) -> Order {
        (self.key, self.signed_at, self.revision)
    }
}

/// Checks a signed Profile and reads it. `None` when the person did not sign it.
pub type ProfileReader<'a> = &'a dyn Fn(&Value) -> Option<Profile>;

/// One line of a person's device: signed by the device, with the signed
/// Profile that names the device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Said {
    line: Signed,
    profile: Value,
}

impl Said {
    pub fn new(
        device: &impl Signs,
        profile: Value,
        person: &str,
        connection: &str,
        at: u64,
        ask: Ask,
    ) -> Self {
        let line = Line {
            schema: LINE_SCHEMA.into(),
            connection: connection.into(),
            person: person.into(),
            at,
            ask,
        };
        Self {
            line: Signed::new(LINE_DOMAIN, &line, device),
            profile,
        }
    }

    /// The device that says it. Only [`Said::read`] proves it.
    pub fn device(&self) -> &str {
        &self.line.signer
    }

    /// The line and the Profile, when the person's own Profile names the
    /// device that signed the line.
    pub fn read(&self, read: ProfileReader) -> Option<(Line, Profile)> {
        let line: Line = self.line.open(LINE_DOMAIN)?;
        let profile = read(&self.profile)?;
        let own = line.schema == LINE_SCHEMA
            && line.person == profile.person
            && profile.devices.contains(&self.line.signer);
        own.then_some((line, profile))
    }

    /// Who passes `number` on to whom with this word, and the turn at which they
    /// said it. `None`: it is another word.
    pub fn passes(
        &self,
        number: &ElastosNumber,
        connection: &str,
        read: ProfileReader,
    ) -> Option<(String, String, u64)> {
        let (line, _) = self.read(read)?;
        match line.ask {
            Ask::Pass {
                number: its,
                to,
                turn,
            } if its == *number && line.connection == connection => Some((line.person, to, turn)),
            _ => None,
        }
    }
}

/// Whether a word to pass a number on, said at turn `said`, still holds for one
/// who knows the number at turn `known`. The offer is a turn of its own. Its
/// owner did something else with the number since, when a later one is known.
pub fn still_offered(said: u64, known: u64) -> bool {
    known <= said.saturating_add(1)
}

/// This number belongs to this person. An issuer signs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    schema: String,
    pub number: ElastosNumber,
    pub connection: String,
    pub person: String,
    pub issued_at: u64,
    pub until: u64,
    /// The issuer is a stand-in: the number is registered nowhere.
    pub stand_in: bool,
    /// The changes of this number until now, counted. Of two cards the one with
    /// the higher turn is the later one.
    #[serde(default)]
    pub turn: u64,
}

impl Card {
    pub(crate) fn new(
        number: &ElastosNumber,
        connection: &str,
        person: &str,
        (issued_at, until): (u64, u64),
        stand_in: bool,
        turn: u64,
    ) -> Self {
        Self {
            schema: CARD_SCHEMA.into(),
            number: number.clone(),
            connection: connection.into(),
            person: person.into(),
            issued_at,
            until,
            stand_in,
            turn,
        }
    }

    pub fn sign(&self, issuer: &impl Signs) -> Signed {
        Signed::new(CARD_DOMAIN, self, issuer)
    }
}

impl Card {
    /// A card that `authority` stands for, for this connection, also one that
    /// ran out.
    pub fn of(signed: &Signed, connection: &str, authority: &dyn Authority) -> Option<Self> {
        let mut card: Self = signed.open(CARD_DOMAIN)?;
        let good = card.schema == CARD_SCHEMA && card.connection == connection;
        card.until = authority
            .until(&signed.signer, &card)
            .filter(|_| good)?
            .min(card.until);
        Some(card)
    }
}

/// A card for this connection that still holds.
pub fn read_card(
    signed: &Signed,
    connection: &str,
    authority: &dyn Authority,
    now: u64,
) -> Option<Card> {
    Card::of(signed, connection, authority)
        .filter(|card| card.issued_at <= now.saturating_add(ASK_WINDOW_SECS) && card.until > now)
}

/// Who has a number and where they are now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub number: ElastosNumber,
    pub person: String,
    /// The name in the newest Profile that came with the answer. The person
    /// chose it, and anybody can choose any name.
    pub name: Option<String>,
    /// [`Profile::order`] of that Profile.
    pub order: Order,
    /// The devices that said "here" and that this Profile names, the newest
    /// word first. Empty: the book does not know where the person is.
    pub devices: Vec<String>,
    /// The answer holds until then.
    pub until: u64,
    pub stand_in: bool,
    /// [`Card::turn`].
    pub turn: u64,
    /// Who passed the number on to whom, in this order, and at which turn. Each
    /// of them signed it.
    pub passed: Vec<(String, String, u64)>,
    /// Its owner offers it to the person who asks.
    pub offered: bool,
}

/// Whom a number led to when a Home last looked. A Home keeps it, and reads it
/// also when a later version wrote more there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub person: String,
    pub turn: u64,
}

impl Found {
    /// What this answer is worth for a Home that knows `known` of the number,
    /// or nothing yet. An issuer can sign what it likes. It cannot go back to
    /// an older card, take a number from its owner without their word or with one
    /// that they took back, or give one to somebody who never said that it is
    /// theirs.
    pub fn follows(&self, known: Option<&Known>) -> Result<Known, Refused> {
        match known {
            None if self.devices.is_empty() => return Err(Refused::Unsaid),
            None => {}
            Some(known) if self.turn < known.turn => return Err(Refused::Older),
            Some(known) => {
                let (mut owner, mut turn) = (&known.person, known.turn);
                for (from, to, said) in &self.passed {
                    // Two turns: the offer, and the other one takes it.
                    let taken = said.saturating_add(2);
                    if from == owner && still_offered(*said, turn) && taken <= self.turn {
                        (owner, turn) = (to, taken);
                    }
                }
                if *owner != self.person {
                    return Err(Refused::Changed);
                }
            }
        }
        Ok(Known {
            person: self.person.clone(),
            turn: self.turn,
        })
    }
}

/// What the asking Home believes of a book's answer to `Find`. The keeper of
/// the book can leave devices out. It cannot add one, and it cannot give the
/// number to another person unless it is the issuer. What an issuer cannot do
/// either is in [`Found::follows`].
pub fn read_found(
    answer: &Answer,
    number: &ElastosNumber,
    connection: &str,
    authority: &dyn Authority,
    read: ProfileReader,
    now: u64,
) -> Result<Found, Refused> {
    let Answer::Found {
        card,
        here,
        passed,
        offered,
    } = answer
    else {
        return Err(Refused::NoAnswer);
    };
    let card = read_card(card, connection, authority, now)
        .filter(|card| card.number == *number)
        .ok_or(Refused::NoAnswer)?;
    let mut said: Vec<(Line, Profile, &str, u64)> = Vec::new();
    for word in here {
        let Some((line, profile)) = word.read(read) else {
            continue;
        };
        let Ask::Here {
            number: its,
            until,
            turn,
        } = &line.ask
        else {
            continue;
        };
        let until = *until;
        // Whoever knows a later turn than the card does not speak for the card.
        let good = its == number
            && *turn <= card.turn
            && line.connection == connection
            && line.person == card.person
            && line.at <= now.saturating_add(ASK_WINDOW_SECS)
            && until > now
            && until <= line.at.saturating_add(HERE_SECS);
        if good {
            said.push((line, profile, word.device(), until));
        }
    }
    let newest = said
        .iter()
        .map(|(_, profile, ..)| profile)
        .max_by_key(|profile| profile.order())
        .cloned();
    if let Some(newest) = &newest {
        said.retain(|(_, _, device, _)| newest.devices.iter().any(|named| named == device));
    }
    said.sort_by_key(|(line, ..)| std::cmp::Reverse(line.at));
    let until = said.iter().map(|(.., until)| *until).min();
    let mut devices: Vec<String> = Vec::new();
    for (_, _, device, _) in &said {
        if !devices.iter().any(|known| known == device) {
            devices.push((*device).to_string());
        }
    }
    let passed = passed.iter();
    let passed = passed.filter_map(|word| word.passes(number, connection, read));
    Ok(Found {
        number: number.clone(),
        person: card.person,
        name: newest.as_ref().map(|profile| profile.name.clone()),
        order: newest.map_or((0, 0, 0), |profile| profile.order()),
        devices,
        until: until.map_or(card.until, |until| until.min(card.until)),
        stand_in: card.stand_in,
        turn: card.turn,
        passed: passed.collect(),
        offered: *offered,
    })
}
