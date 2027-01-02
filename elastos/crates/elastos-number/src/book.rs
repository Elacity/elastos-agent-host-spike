//! The book of one connection: which number belongs to whom, and where each
//! person is now.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::paper::{Ask, Card, Line, Profile, ProfileReader, Said, Signed, Signs};
use crate::paper::{ASK_WINDOW_SECS, CARD_SECS, HERE_SECS};
use crate::ElastosNumber;

const SCHEMA: &str = "elastos.number.book/v1";
/// Numbers in one book, with those that rest. Home reads the whole book for
/// each question, so this first version keeps it small.
pub const PEOPLE_MAX: usize = 1000;
/// Numbers of one person that rest. After that they take one of them again.
const RESTING_MAX: usize = 3;
/// How often a number was passed on, as far as the book can prove it. A Home
/// that last used the number before that asks its person.
const PASSED_MAX: usize = 8;
/// Offers to one person that a book tells at once.
const OFFERS_MAX: usize = 20;
/// How many changes a book may have missed that was put back from a copy.
const MISSED_MAX: u64 = 1000;

/// Chooses the numbers and signs for them. Who that is in the end is open;
/// [`LocalIssuer`] stands in.
pub trait Issuer {
    /// Whether the numbers of this issuer are registered nowhere else.
    fn stands_in(&self) -> bool;
    /// A new number with this many digits, for which `free` says yes.
    fn choose(
        &mut self,
        digits: u8,
        free: &dyn Fn(&ElastosNumber) -> bool,
    ) -> Option<ElastosNumber>;
    fn sign(&self, card: &Card) -> Signed;
}

/// The stand-in: this Home draws its own numbers at random. Another Home that
/// does so knows nothing of them and may draw the same.
pub struct LocalIssuer<K, R> {
    key: K,
    random: R,
    /// Every number of this issuer begins with these digits.
    starts: String,
}

impl<K: Signs, R: FnMut(&mut [u8])> LocalIssuer<K, R> {
    pub fn new(key: K, random: R) -> Self {
        Self {
            key,
            random,
            starts: String::new(),
        }
    }

    /// For an issuer that has one block of a [`crate::Plan`].
    pub fn with_block(mut self, starts: &str) -> Self {
        self.starts = starts.into();
        self
    }
}

impl<K: Signs, R: FnMut(&mut [u8])> Issuer for LocalIssuer<K, R> {
    fn stands_in(&self) -> bool {
        true
    }

    fn choose(
        &mut self,
        digits: u8,
        free: &dyn Fn(&ElastosNumber) -> bool,
    ) -> Option<ElastosNumber> {
        let length = usize::from(digits).checked_sub(1)?;
        for _ in 0..1000 {
            let mut bytes = [0u8; 32];
            (self.random)(&mut bytes);
            // Below 250 every digit is equally likely.
            let even = bytes.iter().filter(|byte| **byte < 250);
            let chosen = even.map(|byte| char::from(b'0' + byte % 10));
            let chosen = self.starts.chars().chain(chosen);
            let chosen: String = chosen.take(length).collect();
            let Ok(number) = ElastosNumber::with_check_digit(&chosen) else {
                continue;
            };
            if !held_back(&number) && free(&number) {
                return Some(number);
            }
        }
        None
    }

    fn sign(&self, card: &Card) -> Signed {
        card.sign(&self.key)
    }
}

/// Numbers that are given to nobody: the two examples, numbers that begin with
/// 0000, and numbers that are easy to remember, which may get a price one day.
/// The check digit does not count, because nobody chose it.
pub fn held_back(number: &ElastosNumber) -> bool {
    let digits = number.digits().as_bytes();
    let chosen = &digits[..digits.len() - 1];
    let mut kinds = chosen.to_vec();
    kinds.sort_unstable();
    kinds.dedup();
    let steps = |step: u8| {
        let next = |pair: &[u8]| (pair[0] - b'0' + step) % 10 == pair[1] - b'0';
        chosen.windows(2).all(next)
    };
    let one_group = chosen.iter().zip(&chosen[4..]).all(|(a, b)| a == b);
    chosen.starts_with(b"0000") || kinds.len() <= 2 || steps(1) || steps(9) || one_group
}

/// What a book answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    /// To `Take` and `Here`: the person's card.
    Card(Signed),
    /// To `GiveBack`.
    Done {},
    Found {
        card: Signed,
        here: Vec<Said>,
        /// The words of those who passed the number on, the oldest first.
        #[serde(default)]
        passed: Vec<Said>,
        /// The owner offers it to whoever asks this.
        #[serde(default)]
        offered: bool,
    },
    Mine(Box<Mine>),
}

/// What a book has of one person. Only the card is signed; the rest is for the
/// person to look at, and the book checks it when they act.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mine {
    /// Of the number in use.
    pub card: Option<Signed>,
    /// To whom the person offers it.
    pub offered_to: Option<String>,
    /// Given back, each with its turn. It has no card: nobody may show one.
    pub resting: Vec<(ElastosNumber, u64)>,
    /// What others offer to this person.
    pub offers: Vec<Offer>,
    /// Their last word to pass the number of [`Ask::Mine`] on, when somebody
    /// took it. It says so also when the number is not in use any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<Said>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub number: ElastosNumber,
    pub turn: u64,
    pub from: String,
}

/// Why there is no answer, in words for a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    Unknown,
    GivenBack,
    NotYours,
    OldDevice,
    Clock,
    HasNumber,
    TooMany,
    Full,
    NotAccepted,
    /// This person asked for too many numbers that nobody has.
    TooOften,
    Unreadable,
    /// The number changed after what this device knows of it.
    Older,
    /// It leads to another person than before, and the one before did not say so.
    Changed,
    /// The person who should have this number does not say that it is theirs.
    Unsaid,
    /// No answer, or one that nobody signed.
    NoAnswer,
}

impl Refused {
    pub fn words(self) -> &'static str {
        match self {
            Self::Unknown => "nobody has this number",
            Self::GivenBack => "this number is not in use any more",
            Self::NotYours => "this number belongs to somebody else",
            Self::OldDevice => "this person has moved to a newer device",
            Self::Clock => "the clocks of the two Homes differ too much",
            Self::HasNumber => "give back the number you have first",
            Self::TooMany => "take one of the numbers again that you gave back",
            Self::Full => "there is no free number at the moment",
            Self::NotAccepted => "the Home that keeps the numbers does not know you",
            Self::TooOften => "too many numbers that nobody has, try again in an hour",
            Self::Unreadable => "the question could not be read",
            Self::Older => "this number has changed since, look again",
            Self::Changed => "this number suddenly leads to somebody else",
            Self::Unsaid => "nobody has confirmed lately that this number is theirs",
            Self::NoAnswer => "the number could not be looked up now",
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

impl std::error::Error for Refused {}

/// An answer or a refusal as it travels.
pub fn to_wire(answer: &Result<Answer, Refused>) -> Value {
    match answer {
        Ok(answer) => json!({ "status": "ok", "data": answer }),
        Err(why) => json!({ "status": "error", "code": why, "message": why.to_string() }),
    }
}

pub fn from_wire(answer: &Value) -> Result<Answer, Refused> {
    match answer["status"].as_str() {
        Some("ok") => Answer::deserialize(&answer["data"]).map_err(|_| Refused::NoAnswer),
        _ => Err(Refused::deserialize(&answer["code"]).unwrap_or(Refused::NoAnswer)),
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    person: String,
    issued_at: u64,
    /// When the person last changed something, by their clock. It is for whoever
    /// reads the book. Nothing is decided by it, because a clock can be put back.
    changed_at: u64,
    until: u64,
    given_back: bool,
    /// [`Profile::order`] of the newest Profile that spoke for this number.
    revision: u64,
    #[serde(default)]
    signed_at: u64,
    #[serde(default)]
    key: u64,
    here: BTreeMap<String, Here>,
    /// [`Card::turn`]. A book of the first version has none.
    #[serde(default)]
    turn: u64,
    /// Who may take the number from its owner, and the owner's word.
    #[serde(default)]
    offer: Option<(String, Said)>,
    /// The words of those who passed it on, the oldest first.
    #[serde(default)]
    passed: Vec<Said>,
}

impl Entry {
    fn change(&mut self, at: u64) {
        self.changed_at = at;
        self.turn = self.turn.saturating_add(1);
        self.offer = None;
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Here {
    at: u64,
    until: u64,
    said: Said,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    schema: String,
    connection: String,
    numbers: BTreeMap<ElastosNumber, Entry>,
}

impl Book {
    pub fn new(connection: &str) -> Self {
        Self {
            schema: SCHEMA.into(),
            connection: connection.into(),
            numbers: BTreeMap::new(),
        }
    }

    /// Whether this is a book of this version for this connection.
    pub fn is_for(&self, connection: &str) -> bool {
        self.schema == SCHEMA && self.connection == connection
    }

    /// Answers one question. `source` is the device that the connection proved,
    /// when it proves one: nobody can hand in what another device said.
    /// Whether the person may ask here at all is the caller's to decide.
    pub fn answer(
        &mut self,
        said: &Said,
        source: Option<&str>,
        read: ProfileReader,
        issuer: &mut dyn Issuer,
        now: u64,
    ) -> Result<Answer, Refused> {
        let (line, profile) = said.read(read).ok_or(Refused::Unreadable)?;
        if line.connection != self.connection || source.is_some_and(|it| it != said.device()) {
            return Err(Refused::Unreadable);
        }
        if line.at.abs_diff(now) > ASK_WINDOW_SECS {
            return Err(Refused::Clock);
        }
        match line.ask.clone() {
            Ask::Mine { number } => {
                let mut mine = self.mine(&line.person, issuer);
                mine.passed = number.and_then(|number| self.passed_by(&line.person, &number, read));
                Ok(Answer::Mine(Box::new(mine)))
            }
            Ask::Find { number } => self.find(&number, &line.person, issuer, now),
            Ask::Take {
                digits,
                again,
                turn,
            } => {
                let again = again.map(|number| (number, turn));
                let number = self.take(&line, &profile, digits, again, issuer, now)?;
                Ok(Answer::Card(self.card(&number, issuer)))
            }
            Ask::Here {
                number,
                until,
                turn,
            } => {
                self.here((&number, turn), (&line, &profile, said), until, now)?;
                Ok(Answer::Card(self.card(&number, issuer)))
            }
            Ask::GiveBack { number, turn } => {
                let entry = self.own(&number, turn, &line, &profile)?;
                if entry.given_back {
                    return Err(Refused::GivenBack);
                }
                entry.change(line.at);
                entry.given_back = true;
                entry.here.clear();
                Ok(Answer::Done {})
            }
            Ask::Pass { number, to, turn } => {
                if elastos_identity::decode_did_key(&to).is_err() {
                    return Err(Refused::Unreadable);
                }
                let entry = self.own(&number, turn, &line, &profile)?;
                if entry.given_back {
                    return Err(Refused::GivenBack);
                }
                entry.change(line.at);
                if to != line.person {
                    entry.offer = Some((to, said.clone()));
                }
                Ok(Answer::Card(self.card(&number, issuer)))
            }
        }
    }

    fn card(&self, number: &ElastosNumber, issuer: &dyn Issuer) -> Signed {
        let entry = &self.numbers[number];
        issuer.sign(&Card::new(
            number,
            &self.connection,
            &entry.person,
            (entry.issued_at, entry.until),
            issuer.stands_in(),
            entry.turn,
        ))
    }

    /// The person's own entry, for a device of the newest Profile that spoke
    /// for it. A word from before the last change changes nothing. A device that
    /// knows a later one is right: the book was put back from an older copy, and
    /// the number was in use at that turn or its owner would not say this. It
    /// stays at rest while they have another one in use.
    fn own(
        &mut self,
        number: &ElastosNumber,
        turn: u64,
        line: &Line,
        profile: &Profile,
    ) -> Result<&mut Entry, Refused> {
        let mut numbers = self.numbers.iter();
        let has_another = numbers.any(|(other, entry)| {
            other != number && entry.person == line.person && !entry.given_back
        });
        let entry = self.numbers.get_mut(number).ok_or(Refused::Unknown)?;
        if entry.person != line.person {
            return Err(Refused::NotYours);
        }
        if profile.order() < (entry.key, entry.signed_at, entry.revision) {
            return Err(Refused::OldDevice);
        }
        if turn < entry.turn {
            return Err(match entry.given_back {
                true => Refused::GivenBack,
                false => Refused::Older,
            });
        }
        if turn - entry.turn > MISSED_MAX {
            return Err(Refused::Unreadable);
        }
        if turn > entry.turn {
            if entry.given_back && has_another {
                return Err(Refused::HasNumber);
            }
            entry.turn = turn;
            entry.offer = None;
            entry.given_back = false;
        }
        (entry.key, entry.signed_at, entry.revision) = profile.order();
        Ok(entry)
    }

    fn take(
        &mut self,
        line: &Line,
        profile: &Profile,
        digits: u8,
        again: Option<(ElastosNumber, u64)>,
        issuer: &mut dyn Issuer,
        now: u64,
    ) -> Result<ElastosNumber, Refused> {
        let mine = |entry: &Entry| entry.person == line.person;
        let mut in_use = self.numbers.iter();
        let in_use = in_use.find(|(_, entry)| mine(entry) && !entry.given_back);
        if let Some((number, turn)) = in_use.map(|(number, entry)| (number.clone(), entry.turn)) {
            if again.is_some_and(|(again, _)| again != number) {
                return Err(Refused::HasNumber);
            }
            self.own(&number, turn, line, profile)?.until = now + CARD_SECS;
            return Ok(number);
        }
        let had = self.numbers.values().filter(|entry| mine(entry)).count();
        if let Some((number, turn)) = again {
            let entry = self.numbers.get_mut(&number).ok_or(Refused::Unknown)?;
            let offer = entry.offer.clone();
            if let Some((to, said)) = offer.filter(|(to, _)| *to == line.person) {
                if turn != entry.turn {
                    return Err(Refused::Older);
                }
                if had >= RESTING_MAX {
                    return Err(Refused::TooMany);
                }
                entry.person = to;
                entry.passed.push(said);
                let too_many = entry.passed.len().saturating_sub(PASSED_MAX);
                entry.passed.drain(..too_many);
                entry.here.clear();
                (entry.key, entry.signed_at, entry.revision) = profile.order();
                entry.change(line.at);
                entry.until = now + CARD_SECS;
                return Ok(number);
            }
            let entry = self.own(&number, turn, line, profile)?;
            entry.change(line.at);
            entry.given_back = false;
            entry.until = now + CARD_SECS;
            return Ok(number);
        }
        if had >= RESTING_MAX {
            return Err(Refused::TooMany);
        }
        if self.numbers.len() >= PEOPLE_MAX {
            return Err(Refused::Full);
        }
        if !matches!(digits, 8 | 12) {
            return Err(Refused::Unreadable);
        }
        let free = |number: &ElastosNumber| {
            let mut given = self.numbers.keys();
            number.digits().len() == usize::from(digits) && !given.any(|it| it.looks_like(number))
        };
        // The issuer chooses, and the book looks again.
        let number = issuer.choose(digits, &free).filter(free);
        let number = number.ok_or(Refused::Full)?;
        let entry = Entry {
            person: line.person.clone(),
            issued_at: now,
            changed_at: line.at,
            until: now + CARD_SECS,
            given_back: false,
            revision: profile.revision,
            signed_at: profile.signed_at,
            key: profile.key,
            here: BTreeMap::new(),
            turn: 1,
            offer: None,
            passed: Vec::new(),
        };
        self.numbers.insert(number.clone(), entry);
        Ok(number)
    }

    fn here(
        &mut self,
        (number, turn): (&ElastosNumber, u64),
        (line, profile, said): (&Line, &Profile, &Said),
        until: u64,
        now: u64,
    ) -> Result<(), Refused> {
        let entry = self.own(number, turn, line, profile)?;
        if entry.given_back {
            return Err(Refused::GivenBack);
        }
        if until <= now || until > line.at + HERE_SECS {
            return Err(Refused::Unreadable);
        }
        let device = said.device();
        // A last word from the future was said before somebody put the clock
        // back. It is no reason to refuse the word of now.
        let last = entry.here.get(device).map(|last| last.at);
        if last.is_some_and(|last| last > line.at && last <= now + ASK_WINDOW_SECS) {
            return Err(Refused::Clock);
        }
        entry.until = now + CARD_SECS;
        entry
            .here
            .retain(|device, here| here.until > now && profile.devices.contains(device));
        let here = Here {
            at: line.at,
            until,
            said: said.clone(),
        };
        entry.here.insert(device.to_string(), here);
        Ok(())
    }

    fn mine(&self, person: &str, issuer: &dyn Issuer) -> Mine {
        let mut mine = Mine::default();
        for (number, entry) in &self.numbers {
            if entry.person == person {
                match entry.given_back {
                    true => mine.resting.push((number.clone(), entry.turn)),
                    false => {
                        mine.card = Some(self.card(number, issuer));
                        mine.offered_to = entry.offer.as_ref().map(|(to, _)| to.clone());
                    }
                }
                continue;
            }
            let offered = entry.offer.as_ref().is_some_and(|(to, _)| to == person);
            if offered && mine.offers.len() < OFFERS_MAX {
                mine.offers.push(Offer {
                    number: number.clone(),
                    turn: entry.turn,
                    from: entry.person.clone(),
                });
            }
        }
        mine
    }

    /// The last word of `person` that gave this number to the next one.
    fn passed_by(&self, person: &str, number: &ElastosNumber, read: ProfileReader) -> Option<Said> {
        let entry = self.numbers.get(number)?;
        let mut words = entry.passed.iter().rev();
        let theirs = |word: &&Said| {
            let passes = word.passes(number, &self.connection, read);
            passes.is_some_and(|(from, ..)| from == person)
        };
        words
            .find(theirs)
            .filter(|_| entry.person != person)
            .cloned()
    }

    fn find(
        &self,
        number: &ElastosNumber,
        person: &str,
        issuer: &dyn Issuer,
        now: u64,
    ) -> Result<Answer, Refused> {
        let entry = self.numbers.get(number).ok_or(Refused::Unknown)?;
        if entry.given_back || entry.until <= now {
            return Err(Refused::GivenBack);
        }
        let here = entry.here.values().filter(|here| here.until > now);
        Ok(Answer::Found {
            card: self.card(number, issuer),
            here: here.map(|here| here.said.clone()).collect(),
            passed: entry.passed.clone(),
            offered: entry.offer.as_ref().is_some_and(|(to, _)| to == person),
        })
    }
}
