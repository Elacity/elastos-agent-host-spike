//! What one person can open and nobody else: a card with a random key in it.
//!
//! The card is closed twice, with the person's passphrase and with the code on
//! their paper. Either opens the note inside. The note has the passphrase, for
//! somebody who forgot it, and the key that signs what this person asks for.
//! There is no third way: neither the setup, the door nor another person has
//! anything that opens it.

use crate::closed::{derive, key_of_passphrase, random, Closed, Key};
use crate::code::Code;
use crate::letter_forms::{composed, keyboard_forms};
use crate::{need, say};
use anyhow::{anyhow, ensure, Context as _, Result};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize as _, Zeroizing};

const SCHEMA: &str = "elastos.household.card/v1";
const WRONG_PASSPHRASE: &str = "This passphrase does not open this place.";
const WRONG_PAPER: &str = "This code does not open this place.";

fn fits(passphrase: &str) -> bool {
    (12..=128).contains(&passphrase.chars().count())
}

/// The rule of Home itself, so that one passphrase serves both: a new one counts
/// with whole letters, and is kept so.
pub fn check_passphrase(passphrase: &str) -> Result<()> {
    need(
        fits(&whole_letters(passphrase)),
        "Use 12 to 128 characters for your passphrase.",
    )
}

fn whole_letters(passphrase: &str) -> Zeroizing<String> {
    Zeroizing::new(composed(passphrase).into_owned())
}

/// A paper code has 125 random bits, so this needs no slow step.
fn key_of_paper(paper: &Code, salt: &[u8]) -> Result<Key> {
    derive(paper.secret(), salt, b"elastos.household.paper/v1")
}

/// How far a person has come at their place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// The place is being made ready. The door does not know this person yet.
    MovingIn,
    /// They live here and have not shown yet that they wrote their code down.
    Paper,
    Living,
    /// They said yes to leaving. Everything here goes.
    Leaving,
}

/// What a person asks the household for, signed with the key in their card.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signed {
    /// The exact bytes that were signed.
    pub text: String,
    signature: String,
}

impl Signed {
    pub fn check(&self, public_key: &str) -> Result<()> {
        let key: [u8; 32] = hex::decode(public_key)?
            .try_into()
            .map_err(|_| anyhow!("wrong key length"))?;
        let signature = Signature::from_slice(&hex::decode(&self.signature)?)?;
        VerifyingKey::from_bytes(&key)?
            .verify_strict(self.text.as_bytes(), &signature)
            .context("the signature does not fit")
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    schema: String,
    pub person_id: String,
    pub name: String,
    pub public_key: String,
    pub made_at: u64,
    pub step: Step,
    by_passphrase: Closed,
    by_paper: Closed,
    note: Closed,
    /// The request to leave, so that a stop in the middle can be finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaving: Option<Signed>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    passphrase: String,
    signing_key: String,
}

impl Drop for Note {
    fn drop(&mut self) {
        self.passphrase.zeroize();
        self.signing_key.zeroize();
    }
}

/// An open card. Its secrets are wiped from memory when it goes.
pub struct Open {
    key: Key,
    note: Note,
}

impl Open {
    pub fn passphrase(&self) -> &str {
        &self.note.passphrase
    }

    pub fn sign(&self, request: &impl Serialize) -> Result<Signed> {
        let mut seed = Key::default();
        hex::decode_to_slice(self.note.signing_key.as_bytes(), &mut seed[..])?;
        let text = serde_json::to_string(request)?;
        let signature = SigningKey::from_bytes(&seed).sign(text.as_bytes());
        Ok(Signed {
            signature: hex::encode(signature.to_bytes()),
            text,
        })
    }

    /// The key of one file in which this person takes their space along.
    pub(crate) fn file_key(&self, salt: &[u8]) -> Result<Key> {
        derive(&self.key[..], salt, b"elastos.household.space-file/v1")
    }
}

impl Card {
    /// A new person: their card, and the code for their paper.
    pub fn new(name: &str, passphrase: &str, now: u64) -> Result<(Self, Code)> {
        check_passphrase(passphrase)?;
        let passphrase = whole_letters(passphrase);
        let name = clean_name(name)?;
        let seed: Key = Zeroizing::new(random());
        let public_key = hex::encode(SigningKey::from_bytes(&seed).verifying_key().as_bytes());
        let person_id = format!("person-{}", hex::encode(random::<8>()));
        let key: Key = Zeroizing::new(random());
        let note = Note {
            passphrase: passphrase.to_string(),
            signing_key: hex::encode(&seed[..]),
        };
        let note_bytes = Zeroizing::new(serde_json::to_vec(&note)?);
        let about = |part: &str| about(part, &person_id, &public_key);
        let salt: [u8; 16] = random();
        let paper = Code::random();
        let card = Self {
            schema: SCHEMA.into(),
            made_at: now,
            step: Step::MovingIn,
            by_passphrase: Closed::close(
                &key_of_passphrase(&passphrase, &salt)?,
                &salt,
                &about("passphrase"),
                &key[..],
            )?,
            by_paper: close_with_paper(&paper, &about("paper"), &key)?,
            note: Closed::close(&key, &[], &about("note"), &note_bytes)?,
            leaving: None,
            name,
            person_id: person_id.clone(),
            public_key: public_key.clone(),
        };
        Ok((card, paper))
    }

    /// Checks a stored card before anything uses it.
    pub fn check(self) -> Result<Self> {
        ensure!(self.schema == SCHEMA, "this card is from another version");
        Ok(self)
    }

    fn about(&self, part: &str) -> Vec<u8> {
        about(part, &self.person_id, &self.public_key)
    }

    /// Whatever keyboard wrote it. An earlier card is closed with the letters as
    /// they were typed then.
    pub fn open(&self, passphrase: &str) -> Result<Open> {
        let salt = self.by_passphrase.salt()?;
        for typed in keyboard_forms(passphrase).iter().filter(|text| fits(text)) {
            let key = key_of_passphrase(typed, &salt)?;
            if let Some(inner) = self.by_passphrase.open(&key, &self.about("passphrase"))? {
                return self.open_note(&inner);
            }
        }
        say(WRONG_PASSPHRASE)
    }

    /// What the browser of this person shows at their place. It opens nothing.
    /// It is made from the card, which stays the same after a new start. With
    /// accounts of their own only this place can read it.
    pub(crate) fn browser_mark(&self) -> Result<String> {
        let card = serde_json::to_vec(&self.by_passphrase)?;
        let mark = derive(
            &card,
            self.person_id.as_bytes(),
            b"elastos.household.browser/v1",
        )?;
        Ok(hex::encode(&mark[..]))
    }

    pub fn open_with_paper(&self, paper: &Code) -> Result<Open> {
        let salt = self.by_paper.salt()?;
        let key = key_of_paper(paper, &salt)?;
        let Some(inner) = self.by_paper.open(&key, &self.about("paper"))? else {
            return say(WRONG_PAPER);
        };
        self.open_note(&inner)
    }

    fn open_note(&self, inner: &[u8]) -> Result<Open> {
        let mut key = Key::default();
        ensure!(inner.len() == key.len(), "the card is damaged");
        key.copy_from_slice(inner);
        let note = self
            .note
            .open(&key, &self.about("note"))?
            .context("the note in the card is damaged")?;
        Ok(Open {
            note: serde_json::from_slice(&note).context("the note in the card is damaged")?,
            key,
        })
    }

    /// A new code for the paper. The old paper opens nothing after this.
    pub fn new_paper(&mut self, open: &Open) -> Result<Code> {
        let paper = Code::random();
        self.by_paper = close_with_paper(&paper, &self.about("paper"), &open.key)?;
        Ok(paper)
    }
}

/// Ties each part of a card to its place in that one person's card.
fn about(part: &str, person_id: &str, public_key: &str) -> Vec<u8> {
    format!("{SCHEMA}\0{part}\0{person_id}\0{public_key}").into_bytes()
}

fn close_with_paper(paper: &Code, about: &[u8], key: &Key) -> Result<Closed> {
    let salt: [u8; 16] = random();
    Closed::close(&key_of_paper(paper, &salt)?, &salt, about, &key[..])
}

/// A name as everybody at the door reads it.
pub fn clean_name(name: &str) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    // Marks that change the direction of the text around them, or show nothing.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    need(
        (1..=40).contains(&name.chars().count()) && !name.contains(hidden),
        "Use a name of 1 to 40 characters.",
    )?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Said;

    const ANNA: &str = "the passphrase of Anna";
    const BEN: &str = "the passphrase of Ben!";

    #[test]
    fn only_the_own_passphrase_and_the_own_paper_open_a_card() {
        let (anna, anna_paper) = Card::new("Anna", ANNA, 1).unwrap();
        let (ben, ben_paper) = Card::new("Ben", BEN, 1).unwrap();
        assert_eq!(ben.open(BEN).unwrap().passphrase(), BEN);
        assert_eq!(ben.open_with_paper(&ben_paper).unwrap().passphrase(), BEN);
        for wrong in [ANNA, "the passphrase of ben!", "", "short"] {
            let error = ben.open(wrong).err().unwrap();
            assert_eq!(error.to_string(), WRONG_PASSPHRASE);
            assert!(error.is::<Said>());
        }
        let error = ben.open_with_paper(&anna_paper).err().unwrap();
        assert_eq!(error.to_string(), WRONG_PAPER);
        anna.open(ANNA).unwrap();
    }

    /// Home counts and compares whole letters, however a keyboard writes them.
    /// A place does the same, or one passphrase would open only one of the two.
    #[test]
    fn one_passphrase_opens_a_card_from_every_keyboard() {
        let whole = "mật khẩu của Lan";
        let apart = "ma\u{323}\u{302}t kha\u{302}\u{309}u cu\u{309}a Lan";
        let vietnamese = "m\u{e2}\u{323}t kh\u{e2}\u{309}u cu\u{309}a Lan";
        for set in [whole, apart, vietnamese] {
            let (card, paper) = Card::new("Lan", set, 1).unwrap();
            for typed in [whole, apart, vietnamese] {
                assert_eq!(card.open(typed).unwrap().passphrase(), whole);
            }
            assert_eq!(card.open_with_paper(&paper).unwrap().passphrase(), whole);
            assert!(card.open("mat khau cua Lan").is_err());
        }
        // Eleven letters are too few for Home, also when they are typed in more
        // pieces, and 128 are not too many.
        let letters = |count| "a\u{308}".repeat(count);
        for (count, fits) in [(11, false), (12, true), (128, true), (129, false)] {
            assert_eq!(check_passphrase(&letters(count)).is_ok(), fits, "{count}");
            assert_eq!(
                Card::new("Lan", &letters(count), 1).is_ok(),
                fits,
                "{count}"
            );
        }
    }

    /// A card from before this rule was closed with the passphrase as typed.
    #[test]
    fn an_earlier_card_opens_with_what_its_person_typed() {
        let (whole, apart) = ("der Schlüssel von Ben", "der Schlu\u{308}ssel von Ben");
        let (mut card, _) = Card::new("Ben", BEN, 1).unwrap();
        let open = card.open(BEN).unwrap();
        let salt: [u8; 16] = random();
        let key = key_of_passphrase(apart, &salt).unwrap();
        let about = card.about("passphrase");
        card.by_passphrase = Closed::close(&key, &salt, &about, &open.key[..]).unwrap();
        for typed in [apart, whole] {
            card.open(typed).unwrap();
        }
    }

    #[test]
    fn a_stored_card_says_nothing_that_opens_it() {
        let (card, paper) = Card::new("Ben", BEN, 1).unwrap();
        let stored = serde_json::to_string(&card).unwrap();
        for secret in [
            BEN,
            &paper.shown(),
            std::str::from_utf8(paper.secret()).unwrap(),
        ] {
            assert!(!stored.contains(secret));
            assert!(!stored.contains(&hex::encode(secret)));
        }
    }

    #[test]
    fn a_part_of_one_card_does_not_fit_into_another() {
        let (anna, _) = Card::new("Anna", ANNA, 1).unwrap();
        let (mut ben, ben_paper) = Card::new("Ben", BEN, 1).unwrap();
        // Somebody who can write Ben's file puts their own lock on it.
        ben.by_passphrase = anna.by_passphrase.clone();
        assert!(ben.open(ANNA).is_err());
        assert!(ben.open(BEN).is_err());
        ben.open_with_paper(&ben_paper).unwrap();
        ben.note = anna.note.clone();
        assert!(ben.open_with_paper(&ben_paper).is_err());
    }

    #[test]
    fn a_new_paper_ends_the_old_one() {
        let (mut card, old) = Card::new("Ben", BEN, 1).unwrap();
        let open = card.open(BEN).unwrap();
        let new = card.new_paper(&open).unwrap();
        assert!(card.open_with_paper(&old).is_err());
        assert_eq!(card.open_with_paper(&new).unwrap().passphrase(), BEN);
        card.open(BEN).unwrap();
    }

    #[test]
    fn a_signed_request_fits_one_person_and_one_text() {
        let (anna, _) = Card::new("Anna", ANNA, 1).unwrap();
        let (ben, _) = Card::new("Ben", BEN, 1).unwrap();
        let mut signed = ben.open(BEN).unwrap().sign(&"leave").unwrap();
        signed.check(&ben.public_key).unwrap();
        assert!(signed.check(&anna.public_key).is_err());
        signed.text = "\"stay\"".into();
        assert!(signed.check(&ben.public_key).is_err());
    }

    #[test]
    fn names_are_shown_as_they_are() {
        assert_eq!(clean_name("  Anna   Lee ").unwrap(), "Anna Lee");
        assert_eq!(clean_name("陈榕").unwrap(), "陈榕");
        for bad in ["", "  ", "a\u{202e}b", "a\u{200b}", &"x".repeat(41)] {
            assert!(clean_name(bad).is_err(), "{bad:?}");
        }
    }
}
