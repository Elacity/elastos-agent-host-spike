//! The saved game and the three kept states of one game.
//!
//! Home keeps them in the person's own folder, where the page kept them, under
//! the checksum of the game. A save always names the version it goes over. So
//! two windows with the same game never write over each other: the second one
//! stops saving, goes on playing, and asks the person.

use elastos_capsule_os::v3::{Home, Refused, Why};
use serde::Deserialize;
use serde_json::json;

/// The right to all of them. Home gives it with the game, without a question.
pub const ALL: &str = "localhost://launch/saved/*";
const PLACE: &str = "localhost://launch/saved/";
/// The saved game, then the three states.
pub const SLOTS: usize = 3;
/// Between two saves of a game that writes all the time, in pictures.
const REST: u32 = 120;

pub const CHANGED: &str =
    "Saved data changed in another window. This game is still running; automatic saving stopped.";
pub const UNSURE: &str = "Save was not confirmed. Keep this game open; automatic saving stopped.";
pub const UNREADABLE: &str =
    "Saved data is unavailable. The game was not started, so nothing of it is lost.";

/// What Home has under one name, as far as the app knows.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Known {
    /// It could not be read. The app does not write over what it has not seen.
    #[default]
    Unread,
    Nothing,
    /// Something, in this version.
    Version(String),
}

/// A save that Home did not take, or may not have taken.
#[derive(Debug)]
struct Failed {
    slot: usize,
    bytes: Vec<u8>,
    /// Nobody knows whether it arrived.
    unsure: bool,
}

/// What the person has to decide, and for which slot.
#[derive(Debug, PartialEq)]
pub enum Checked {
    /// Saving goes on.
    GoesOn,
    /// What is kept differs from this game. The person chooses.
    Differs(usize),
}

pub struct Saves {
    place: String,
    game: String,
    grants: Option<(String, String)>,
    known: [Known; SLOTS + 1],
    /// The newest saved game that Home does not have yet.
    waiting: Option<Vec<u8>>,
    rest: u32,
    failed: Option<Failed>,
    /// What Home has, given to the game that has not taken it yet.
    offered: Option<(usize, Known)>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Told {
    status: String,
    code: String,
    message: String,
    data: Data,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Data {
    content: Option<String>,
    revision: Option<String>,
}

fn told(answer: &[u8]) -> Result<Data, Refused> {
    let told: Told = serde_json::from_slice(answer)
        .map_err(|_| Refused::new(Why::Internal, "Home gave an unexpected answer"))?;
    match (told.status.as_str(), told.code.as_str()) {
        ("ok", _) => Ok(told.data),
        (_, "revision_conflict") => Err(Refused::conflict(told.message)),
        _ => Err(Refused::unavailable(told.message)),
    }
}

impl Saves {
    /// `place` is Home's name for where the games of this kind keep theirs, and
    /// `game` the checksum of this one.
    pub fn new(place: &str, game: &str) -> Self {
        Self {
            place: place.into(),
            game: game.into(),
            grants: None,
            known: Default::default(),
            waiting: None,
            rest: 0,
            failed: None,
            offered: None,
        }
    }

    fn name(&self, slot: usize) -> String {
        let ending = match slot {
            0 => "sav".to_string(),
            slot => format!("ss{slot}"),
        };
        format!("{PLACE}{}/{}.{ending}", self.place, self.game)
    }

    /// The rights to read and to write. They are asked for once in a run.
    pub async fn ask<H: Home>(&mut self, home: &H) -> Result<(), Refused> {
        if self.grants.is_none() {
            const WHY: &str = "Keep the saved games of this app";
            let read = home.allow(ALL, "read", WHY).await?;
            let write = home.allow(ALL, "write", WHY).await?;
            self.grants = Some((read.id, write.id));
        }
        Ok(())
    }

    fn grants(&self) -> Result<&(String, String), Refused> {
        let grants = self.grants.as_ref();
        grants.ok_or_else(|| Refused::denied("the app may not keep saved games"))
    }

    /// What Home has in this slot now, and its version.
    async fn look<H: Home>(&self, home: &H, slot: usize) -> Result<(Vec<u8>, Known), Refused> {
        let (read, _) = self.grants()?;
        let name = self.name(slot);
        let params = json!({ "path": name }).to_string().into_bytes();
        let data = told(&home.invoke(&name, "load", read, params).await?)?;
        let unexpected = || Refused::new(Why::Internal, "Home gave an unexpected answer");
        match (data.content, data.revision) {
            (None, _) => Ok((Vec::new(), Known::Nothing)),
            (Some(content), Some(revision)) => {
                let bytes = from_base64(&content).ok_or_else(unexpected)?;
                Ok((bytes, Known::Version(revision)))
            }
            _ => Err(unexpected()),
        }
    }

    /// Reads a slot. Afterwards the app may write there.
    pub async fn read<H: Home>(&mut self, home: &H, slot: usize) -> Result<Vec<u8>, Refused> {
        self.known[slot] = Known::Unread;
        let (bytes, known) = self.look(home, slot).await?;
        self.known[slot] = known;
        Ok(bytes)
    }

    pub fn known(&self, slot: usize) -> &Known {
        &self.known[slot]
    }

    /// Why nothing is saved at the moment, if so.
    pub fn stopped(&self) -> Option<&'static str> {
        self.failed.as_ref().map(|failed| match failed.unsure {
            true => UNSURE,
            false => CHANGED,
        })
    }

    /// The game wrote its saved game anew.
    pub fn wrote(&mut self, bytes: Vec<u8>) {
        self.waiting = Some(bytes);
    }

    /// Whether a save should go out now. `hurry`: the person pauses or leaves.
    pub fn is_due(&mut self, hurry: bool) -> bool {
        self.rest = self.rest.saturating_sub(1);
        self.waiting.is_some() && self.failed.is_none() && (hurry || self.rest == 0)
    }

    /// Sends the newest saved game, if one waits.
    pub async fn send<H: Home>(&mut self, home: &H) -> Result<(), &'static str> {
        if self.failed.is_some() {
            return Err(self.stopped().unwrap_or(UNSURE));
        }
        match self.waiting.take() {
            Some(bytes) => {
                self.rest = REST;
                self.write(home, 0, bytes).await
            }
            None => Ok(()),
        }
    }

    /// Writes one slot over the version that the app knows.
    pub async fn write<H: Home>(
        &mut self,
        home: &H,
        slot: usize,
        bytes: Vec<u8>,
    ) -> Result<(), &'static str> {
        if let Some(why) = self.stopped() {
            return Err(why);
        }
        let revision = match &self.known[slot] {
            Known::Unread => {
                return Err("This slot could not be read. Saving there is unavailable.")
            }
            Known::Nothing => None,
            Known::Version(revision) => Some(revision.clone()),
        };
        let answer = async {
            let (_, write) = self.grants()?;
            let name = self.name(slot);
            let content = to_base64(&bytes);
            let params = json!({ "path": name, "content": content, "revision": revision });
            let params = params.to_string().into_bytes();
            let data = told(&home.invoke(&name, "keep", write, params).await?)?;
            data.revision
                .ok_or_else(|| Refused::new(Why::Internal, "Home gave an unexpected answer"))
        };
        match answer.await {
            Ok(revision) => {
                self.known[slot] = Known::Version(revision);
                Ok(())
            }
            Err(why) => {
                self.failed = Some(Failed {
                    slot,
                    bytes,
                    unsure: why.why != Why::Conflict,
                });
                Err(self.stopped().unwrap_or(UNSURE))
            }
        }
    }

    /// Looks at what Home has after a save that failed.
    pub async fn check<H: Home>(&mut self, home: &H) -> Result<Checked, Refused> {
        let Some(slot) = self.failed.as_ref().map(|failed| failed.slot) else {
            return Ok(Checked::GoesOn);
        };
        let (bytes, known) = self.look(home, slot).await?;
        let Some(failed) = &self.failed else {
            return Ok(Checked::GoesOn);
        };
        let arrived = failed.unsure && bytes == failed.bytes;
        let untouched = failed.unsure && known == self.known[slot];
        if !arrived && !untouched {
            if bytes.is_empty() {
                let gone = "Saved data is unavailable. Your current game is unchanged.";
                return Err(Refused::unavailable(gone));
            }
            return Ok(Checked::Differs(slot));
        }
        self.known[slot] = known;
        let failed = self.failed.take().filter(|_| !arrived && slot == 0);
        if let Some(failed) = failed.filter(|_| self.waiting.is_none()) {
            // It never arrived, and nothing newer waits: it goes out again.
            self.waiting = Some(failed.bytes);
        }
        self.rest = 0;
        Ok(Checked::GoesOn)
    }

    /// The person takes what Home has. The caller loads it into the game and
    /// then says so with [`Saves::took`].
    pub async fn take<H: Home>(&mut self, home: &H, slot: usize) -> Result<Vec<u8>, Refused> {
        let (bytes, known) = self.look(home, slot).await?;
        if bytes.is_empty() {
            let gone = "Saved data is unavailable. Your current game is unchanged.";
            return Err(Refused::unavailable(gone));
        }
        self.offered = Some((slot, known));
        Ok(bytes)
    }

    /// The game goes on from what Home has.
    pub fn took(&mut self) {
        if let Some((slot, known)) = self.offered.take() {
            self.known[slot] = known;
        }
        self.failed = None;
        self.waiting = None;
        self.rest = 0;
    }
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn to_base64(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let byte = |at: usize| u32::from(part.get(at).copied().unwrap_or(0));
        let all = byte(0) << 16 | byte(1) << 8 | byte(2);
        for at in 0..4 {
            let letter = LETTERS[(all >> (18 - 6 * at) & 63) as usize] as char;
            text.push(if at <= part.len() { letter } else { '=' });
        }
    }
    text
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let value = |letter: u8| {
        Some(match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    };
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let parts = text.as_bytes().chunks(4);
    let last = parts.len().checked_sub(1);
    for (number, part) in parts.enumerate() {
        let letters = part.iter().take_while(|letter| **letter != b'=').count();
        if part.len() != 4 || letters < 2 || (letters < 4 && Some(number) != last) {
            return None;
        }
        if part[letters..].iter().any(|letter| *letter != b'=') {
            return None;
        }
        let mut all = 0u32;
        for letter in &part[..letters] {
            all = all << 6 | u32::from(value(*letter)?);
        }
        all <<= 6 * (4 - letters);
        bytes.extend(&all.to_be_bytes()[1..letters]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_go_to_home_and_back() {
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foobar", "Zm9vYmFy"),
            (b"\xff\xfe\xfd", "//79"),
        ] {
            assert_eq!(to_base64(bytes), text);
            assert_eq!(from_base64(text).as_deref(), Some(bytes));
        }
        let all: Vec<u8> = (0..=255).cycle().take(70_001).collect();
        assert_eq!(from_base64(&to_base64(&all)), Some(all));
        for broken in [
            "Z",
            "Zg=",
            "Zg",
            "Z===",
            "Zg==Zg==",
            "Zm9\u{f6}",
            "Z g=",
            "Zg=a",
        ] {
            assert_eq!(from_base64(broken), None, "{broken}");
        }
    }

    #[test]
    fn every_slot_has_the_name_that_the_page_gave_it() {
        let saves = Saves::new("gba-ucity", "ab12");
        let names: Vec<_> = (0..=SLOTS).map(|slot| saves.name(slot)).collect();
        let expected = ["sav", "ss1", "ss2", "ss3"];
        for (name, ending) in names.iter().zip(expected) {
            assert_eq!(
                name,
                &format!("localhost://launch/saved/gba-ucity/ab12.{ending}")
            );
        }
    }

    #[test]
    fn a_game_that_writes_all_the_time_saves_every_two_seconds() {
        let mut saves = Saves::new("gba-ucity", "ab12");
        assert!(!saves.is_due(true), "nothing waits");
        saves.wrote(vec![1]);
        assert!(saves.is_due(false));
        saves.rest = REST;
        let due = (1..).find(|_| saves.is_due(false)).unwrap();
        assert_eq!(due, REST);
        saves.rest = REST;
        assert!(saves.is_due(true), "a pause does not wait");
    }
}
