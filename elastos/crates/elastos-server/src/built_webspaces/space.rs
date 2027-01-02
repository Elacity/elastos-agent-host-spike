//! One WebSpace while its operator is a guest here.
//!
//! Home does the work and the operator's program only says things: which place
//! an unusual address means, and yes or no to what a member wants to put in.
//! Home checks the member's key before it asks, and again for the place that the
//! program named. What members put in lies in the guest's sealed space under
//! numbers. Names, authors and keys stay in memory.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use elastos_webspace::{
    check_item, clean_words, Answer, Ask, Count, Kind, May, Place, Row, Thing, Who,
};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use super::files::{self, LetIn};
use super::key::MemberKey;
use super::moments::{shown, stamp, stamped};
use super::persons::Persons;
#[cfg(unix)]
use super::program::Answered;
use super::program::Answers;
use super::sealed::Sealed;
use crate::enclave::{EnclaveError, EnclaveHandle, EnclaveRelPath};

pub(super) type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

const MAX_THING_BYTES: usize = 8 * 1024 * 1024;
const MAX_MESSAGE_BYTES: usize = 4 * 1024;
const MAX_ADDRESS_BYTES: usize = 600;
const MOST_WAITING: usize = 16;
/// A channel or a table in one file shows this many of its newest things.
const NEWEST: usize = 500;
/// The same message under the same name in this time is a second try.
const SECOND_TRY_MS: u64 = 60_000;
/// One request brings own copies back for so long. The next one goes on.
const BACK_LASTS_MS: u64 = 4_000;
/// After so many questions that broke the program, it is not asked about the
/// other copies.
const MOST_BROKEN: usize = 3;
/// The code of a refusal that is the program's failure and not its no.
const BROKEN: &str = "webspace_broken";

const ABOUT: &str = "_about.txt";
/// The same for a program or an agent. The text names it, and no list does.
const FOR_PROGRAMS: &str = "_about.json";
/// In a member's Documents: this folder is one that they made here.
const FOLDER: &str = "_folder.txt";
const FOLDER_SAYS: &str =
    "This file brings the folder back to the WebSpace, also when it is empty.\n";
const ALL_TEXT: &str = "_all.txt";
const ALL_ROWS: &str = "_all.json";

/// Why Home or the operator's program did not do it, in words for a person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Refusal {
    pub code: &'static str,
    pub words: String,
}

type Res<T> = Result<T, Refusal>;

fn no<T>(code: &'static str, words: impl Into<String>) -> Res<T> {
    let words = words.into();
    Err(Refusal { code, words })
}

impl From<EnclaveError> for Refusal {
    fn from(error: EnclaveError) -> Self {
        let words = match error {
            EnclaveError::Closed => say!("server.this_webspace_has_ended"),
            EnclaveError::LimitExceeded(_) => say!("server.there_is_no_more_room_in_this_webspace"),
            _ => say!("server.the_sealed_space_of_this_webspace_could_not"),
        };
        tracing::warn!("a WebSpace's sealed space: {error}");
        Self {
            code: "unavailable",
            words: words.into(),
        }
    }
}

/// One thing that a member put in.
struct Kept {
    /// Its name in the sealed space.
    number: u64,
    place: String,
    /// Its name in the place.
    item: String,
    thing: Thing,
    /// The person on this Home, and their public identity.
    person: String,
    by: String,
    label: String,
    at_ms: u64,
    size: u64,
    /// The bytes it takes in the one file of a whole channel or table.
    in_all: u64,
    /// The name the app gave it, and what it held, to know a second try.
    asked: String,
    sum: [u8; 32],
    /// The member's own copy. One that came back keeps the name it had, also
    /// when the name on the member's key is another one now.
    copy: String,
}

#[derive(Default)]
struct Book {
    things: Vec<Kept>,
    next: u64,
    /// The numbers of what is out and still has to be removed.
    gone: Vec<u64>,
    /// The people whose own copies came back in this stay, or are coming.
    back: BTreeMap<String, Back>,
}

/// How far a member's own copies have come back.
#[derive(Default)]
struct Back {
    done: bool,
    /// Those that did not, by their path, and why.
    not: BTreeMap<String, String>,
    /// Questions about them to which the program gave no yes and no no.
    broken: usize,
}

/// The member who asks.
struct Me {
    person: String,
    did: String,
    label: String,
    keys: Vec<MemberKey>,
    /// What the operator lets everybody do here who has an identity.
    everybody: Vec<May>,
}

impl Me {
    /// Whether anything here is for them.
    fn comes_in(&self) -> bool {
        !self.keys.is_empty() || !self.everybody.is_empty()
    }

    fn may(&self, may: May, place: &str) -> bool {
        if self.everybody.contains(&may) {
            return true;
        }
        let good = |key: &&MemberKey| key.may.contains(&may) && key.covers(place);
        self.keys.iter().any(|key| good(&key))
    }
}

/// What an address names.
enum Found {
    /// A place, or some rows of a table.
    Place(String, BTreeMap<String, String>),
    /// A folder inside a place, by the names in it.
    Under(String, String),
    /// One thing, by where it stands in the book.
    Thing(usize),
    /// `_about.txt` or the one file of a whole channel or table.
    Homes(String, BTreeMap<String, String>, &'static str),
}

pub(super) struct Space {
    pub let_in: LetIn,
    pub sealed: Sealed,
    /// The operator's program, in a closed process of its own.
    program: Answers,
    room: EnclaveHandle,
    home: PathBuf,
    persons: Arc<dyn Persons>,
    clock: Clock,
    book: Mutex<Book>,
    /// So many requests wait for this WebSpace. One more is told to come back.
    pub turns: Arc<tokio::sync::Semaphore>,
}

struct New<'a> {
    place: &'a str,
    /// The name the app asked for.
    asked: &'a str,
    bytes: &'a [u8],
    /// When this comes from the member's own copy: the moment it was put in.
    from_copy: Option<u64>,
}

impl Space {
    pub fn new(
        home: PathBuf,
        let_in: LetIn,
        sealed: Sealed,
        program: Answers,
        room: EnclaveHandle,
        persons: Arc<dyn Persons>,
        clock: Clock,
    ) -> Self {
        Self {
            let_in,
            sealed,
            program,
            room,
            home,
            persons,
            clock,
            book: Mutex::default(),
            turns: Arc::new(tokio::sync::Semaphore::new(MOST_WAITING)),
        }
    }

    pub fn name(&self) -> &str {
        &self.sealed.about.name
    }

    fn title(&self) -> &str {
        &self.sealed.about.title
    }

    /// Answer one request of `person`, `None` when Home does not know who asks.
    /// It waits for the program and for the disk.
    pub fn answer(&self, person: Option<&str>, op: &str, text: &str, body: &Value) -> Value {
        match self.answered(person, op, text, body) {
            Ok(data) => json!({"status": "ok", "data": data}),
            Err(Refusal { code, words }) => {
                let code = if code == BROKEN { "unavailable" } else { code };
                super::refused(code, words)
            }
        }
    }

    /// This WebSpace in the list of all, for a person with a key. It waits for
    /// nobody else's request.
    pub fn card(&self, person: &str) -> Option<Value> {
        let me = self.member(person).ok()?;
        me.comes_in().then(|| self.own_entry())
    }

    fn own_entry(&self) -> Value {
        let mut entry = entry(self.name(), true, 0, "space", true);
        entry["title"] = self.title().into();
        entry
    }

    fn answered(&self, person: Option<&str>, op: &str, text: &str, body: &Value) -> Res<Value> {
        let Some(person) = person else {
            return no(
                "denied",
                say!("server.only_a_person_with_a_key_can_open_this"),
            );
        };
        if text.len() > MAX_ADDRESS_BYTES {
            return no("invalid", say!("server.this_address_is_too_long"));
        }
        let me = self.member(person)?;
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let owns = book.things.iter().any(|kept| kept.person == me.person);
        let may_ask = me.comes_in() || (owns && op == "delete");
        if !may_ask {
            return no(
                "denied",
                format!(
                    say!("server.you_have_no_key_to_title_its_operator_can"),
                    title = self.title()
                ),
            );
        }
        self.clear(&mut book, None);
        self.bring_back(&mut book, &me);
        match op {
            "list" => match self.find(&book, &me, text)? {
                Found::Place(place, only) => self.list(&book, &me, &place, &only),
                Found::Under(place, under) => Ok(self.list_folder(&book, &me, &place, &under)),
                Found::Thing(_) | Found::Homes(..) => {
                    no("invalid", say!("server.this_is_a_file_not_a_place"))
                }
            },
            "stat" | "resolve" => {
                let found = self.find(&book, &me, text)?;
                self.stat(&book, &me, found)
            }
            "exists" => match self.find(&book, &me, text) {
                Ok(_) => Ok(json!(true)),
                Err(refusal) if refusal.code == "not_found" => Ok(json!(false)),
                Err(refusal) => Err(refusal),
            },
            "read" => {
                let bytes = match self.find(&book, &me, text)? {
                    Found::Thing(at) => self.bytes(&book.things[at])?,
                    Found::Homes(place, _, ABOUT) => self.about(&book, &me, &place)?.into_bytes(),
                    Found::Homes(_, _, FOR_PROGRAMS) => self.for_programs(),
                    Found::Homes(place, only, _) => self.whole(&book, &place, &only)?,
                    Found::Place(..) | Found::Under(..) => {
                        return no("invalid", say!("server.this_is_a_place_not_a_file"))
                    }
                };
                crate::enclave::bridge::read_window(&bytes, body).map_err(|refusal| Refusal {
                    code: "invalid",
                    words: refusal["message"].as_str().unwrap_or_default().into(),
                })
            }
            "write" => self.write(&mut book, &me, text, body),
            "mkdir" => self.mkdir(&mut book, &me, text, None),
            "delete" => self.take_out(&mut book, &me, text),
            _ => no(
                "operation_not_allowed",
                say!("server.a_webspace_does_not_do_that"),
            ),
        }
    }

    fn member(&self, person: &str) -> Res<Me> {
        let unknown = |error: anyhow::Error| {
            tracing::warn!("a member of {} is not known: {error:#}", self.name());
            Refusal {
                code: "unavailable",
                words: say!("server.home_could_not_check_your_key_try_again").into(),
            }
        };
        let Some(did) = self.persons.identity(person).map_err(unknown)? else {
            return no(
                "denied",
                say!("server.a_webspace_knows_its_members_by_their_profile"),
            );
        };
        let now = (self.clock)() / 1000;
        let mut keys = files::keys(&self.home, &self.let_in, now).map_err(unknown)?;
        keys.retain(|key| key.holder == did);
        let everybody = self.sealed.about.everybody.clone();
        let label = match keys.first() {
            Some(key) => label(&key.name, &did),
            None if everybody.is_empty() => label("a former member", &did),
            None => {
                let name = self.persons.name(person).unwrap_or_default();
                label(&name_in_a_path(&name), &did)
            }
        };
        Ok(Me {
            person: person.to_string(),
            did,
            label,
            keys,
            everybody,
        })
    }

    /// What the program is told of a member.
    fn who(&self, me: &Me) -> Who {
        let mut sum = Sha256::new();
        for part in ["elastos.webspace.member", self.name(), &me.did] {
            sum.update(part.as_bytes());
            sum.update([0]);
        }
        Who {
            member: hex::encode(&sum.finalize()[..8]),
            // The operator wrote the names on the keys. It learns no other name.
            name: match me.keys.is_empty() {
                true => label("a guest", &me.did),
                false => me.label.clone(),
            },
        }
    }

    /// The name that the program hears for this person.
    #[cfg(all(test, not(elastos_unsupported_os_check)))]
    pub fn who_for_test(&self, person: &str) -> String {
        self.who(&self.member(person).unwrap()).name
    }

    fn broken<T>(&self, what: &str) -> Res<T> {
        tracing::warn!("the program of {} {what}", self.name());
        no(
            BROKEN,
            format!(
                say!("server.title_does_not_work_as_it_says_of_itself_its"),
                title = self.title(),
                what = what
            ),
        )
    }

    fn ask(&self, ask: &Ask) -> Res<Answer> {
        let Ok(question) = serde_json::to_vec(ask) else {
            return self.broken("could not be asked");
        };
        // Home calls this off its async threads.
        let asked = tokio::runtime::Handle::current().block_on(self.program.ask(&question));
        let said = match asked {
            #[cfg(unix)]
            Ok(Answered::Said(said)) => said,
            #[cfg(unix)]
            Ok(Answered::Broke(why)) => {
                tracing::warn!("the program of {} broke: {why}", self.name());
                return self.broken("gave no answer");
            }
            #[cfg(not(unix))]
            Ok(Ok(said)) => said,
            #[cfg(not(unix))]
            Ok(Err(why)) => {
                tracing::warn!("the program of {} broke: {why}", self.name());
                return self.broken("gave no answer");
            }
            Err(error) => {
                tracing::warn!("{} has no process to run in: {error:#}", self.name());
                return self.broken("gave no answer");
            }
        };
        match Answer::read(&said) {
            Ok(Answer::No { why }) => {
                let why = clean_words(&why, 200);
                let why = if why.is_empty() { "No." } else { &why };
                no("denied", format!("{} says: {why}", self.name()))
            }
            Ok(answer) => Ok(answer),
            Err(what) => self.broken(what),
        }
    }

    /// The place at `address`, for a member whose key is for it or for
    /// something in it. The empty address is the WebSpace itself.
    fn seen<'a>(&'a self, me: &Me, address: &str) -> Res<Option<&'a Place>> {
        let about = &self.sealed.about;
        let place = about.place(address);
        if place.is_none() && !address.is_empty() {
            return no("not_found", say!("server.there_is_no_such_place_here"));
        }
        let inside = |other: &str| address.is_empty() || other.starts_with(&format!("{address}/"));
        let sees = me.may(May::Read, address)
            || about
                .all_places()
                .iter()
                .any(|(other, _)| inside(other) && me.may(May::Read, other));
        match sees {
            true => Ok(place),
            false => no("denied", say!("server.your_key_is_not_for_this_place")),
        }
    }

    /// What `text` names. Home reads the names that are in the description and
    /// in the place itself, so no program stands before a thing that is there.
    /// The program reads the rest, and Home checks the key for its answer too.
    fn find(&self, book: &Book, me: &Me, text: &str) -> Res<Found> {
        let (before, last) = text.rsplit_once('/').unwrap_or(("", text));
        let homes = [ABOUT, FOR_PROGRAMS, ALL_TEXT, ALL_ROWS]
            .into_iter()
            .find(|name| *name == last);
        if let Some(name) = homes {
            let (place, only) = match self.find(book, me, before)? {
                Found::Place(place, only) => (place, only),
                _ => return no("not_found", say!("server.there_is_no_such_file_here")),
            };
            let kind = self.sealed.about.place(&place).map(|place| place.kind);
            let is_there = match name {
                ALL_TEXT => kind == Some(Kind::Channel),
                ALL_ROWS => kind == Some(Kind::Table),
                FOR_PROGRAMS => place.is_empty(),
                _ => only.is_empty(),
            };
            return match is_there {
                true => Ok(Found::Homes(place, only, name)),
                false => no("not_found", say!("server.there_is_no_such_file_here")),
            };
        }
        if text.is_empty() || self.sealed.about.place(text).is_some() {
            self.seen(me, text)?;
            return Ok(Found::Place(text.to_string(), BTreeMap::new()));
        }
        if let Some((place, rest)) = self.sealed.about.split(text) {
            let address = address_before(text, rest);
            if place.kind != Kind::Group {
                self.seen(me, address)?;
                if let Some(found) = thing_at(book, me, address, rest) {
                    return Ok(found);
                }
            }
        }
        let who = self.who(me);
        let text = text.to_string();
        let Answer::Named { place, item, only } = self.ask(&Ask::Name { text, who })? else {
            return self.broken("did not say what an address names");
        };
        if !place.is_empty() && self.sealed.about.place(&place).is_none() {
            return self.broken("named a place that it does not have");
        }
        let named = self.seen(me, &place)?;
        if !only.is_empty() {
            let columns = named.map(|place| &place.columns[..]).unwrap_or_default();
            let known = |name: &String| columns.iter().any(|column| column.name == *name);
            return match only.keys().all(known) && item.is_empty() {
                true => Ok(Found::Place(place, only)),
                false => no("not_found", say!("server.this_table_has_no_such_column")),
            };
        }
        if item.is_empty() {
            return Ok(Found::Place(place, only));
        }
        match thing_at(book, me, &place, &item) {
            Some(found) => Ok(found),
            None => no(
                "not_found",
                say!("server.there_is_nothing_with_this_name_here"),
            ),
        }
    }

    fn list(
        &self,
        book: &Book,
        me: &Me,
        address: &str,
        only: &BTreeMap<String, String>,
    ) -> Res<Value> {
        let place = self.sealed.about.place(address);
        let kind = place.map(|place| place.kind);
        if kind == Some(Kind::Folder) {
            return Ok(self.list_folder(book, me, address, ""));
        }
        let mut entries = Vec::new();
        if only.is_empty() {
            entries.push(self.homes_entry(book, me, address, only, ABOUT)?);
        }
        let (name, things) = match kind {
            Some(Kind::Channel) => (ALL_TEXT, in_order(book, address)),
            Some(Kind::Table) => (ALL_ROWS, self.rows(book, address, only)?),
            _ => {
                let places = place.map_or(&self.sealed.about.places, |place| &place.places);
                for place in places {
                    let address = match address {
                        "" => place.name.clone(),
                        above => format!("{above}/{}", place.name),
                    };
                    if self.seen(me, &address).is_ok() {
                        entries.push(self.place_entry(me, &place.name, &address, place));
                    }
                }
                return Ok(json!(entries));
            }
        };
        entries.push(self.homes_entry(book, me, address, only, name)?);
        entries.extend(things.iter().map(|kept| thing_entry(me, &kept.item, kept)));
        Ok(json!(entries))
    }

    fn list_folder(&self, book: &Book, me: &Me, place: &str, under: &str) -> Value {
        let mut entries = Vec::new();
        if under.is_empty() {
            entries.extend(self.homes_entry(book, me, place, &BTreeMap::new(), ABOUT));
        }
        let before = match under {
            "" => String::new(),
            under => format!("{under}/"),
        };
        let mut folders = BTreeSet::new();
        for kept in book.things.iter().filter(|kept| kept.place == place) {
            let Some(rest) = kept.item.strip_prefix(&before) else {
                continue;
            };
            let folder = match rest.split_once('/') {
                Some((folder, _)) => folder,
                None if kept.thing == Thing::Folder => rest,
                None => {
                    entries.push(thing_entry(me, rest, kept));
                    continue;
                }
            };
            folders.insert(folder);
        }
        let readonly = !me.may(May::Add, place);
        entries.extend(
            folders
                .into_iter()
                .map(|name| entry(name, true, 0, "space-folder", readonly)),
        );
        json!(entries)
    }

    fn place_entry(&self, me: &Me, name: &str, address: &str, place: &Place) -> Value {
        let kind = match place.kind {
            Kind::Folder => "space-folder",
            Kind::Channel => "space-channel",
            Kind::Table => "space-table",
            Kind::Group => "space-group",
        };
        let readonly = place.kind == Kind::Group || !me.may(May::Add, address);
        let mut entry = entry(name, true, 0, kind, readonly);
        entry["title"] = place.title.as_str().into();
        entry["rules"] = place.rules.as_str().into();
        entry
    }

    fn homes_entry(
        &self,
        book: &Book,
        me: &Me,
        place: &str,
        only: &BTreeMap<String, String>,
        name: &str,
    ) -> Res<Value> {
        let size = match name {
            ABOUT => self.about(book, me, place)?.len() as u64,
            FOR_PROGRAMS => self.for_programs().len() as u64,
            ALL_ROWS if !only.is_empty() => self.whole(book, place, only)?.len() as u64,
            _ => {
                let things = in_order(book, place);
                let left_out = things.len().saturating_sub(NEWEST);
                let lines: u64 = things[left_out..].iter().map(|kept| kept.in_all).sum();
                let around = self.around(place, left_out);
                // The last row of a table has no comma behind it.
                let no_comma = if name == ALL_ROWS { lines.min(2) } else { 0 };
                (around.0.len() + around.1.len()) as u64 + lines - no_comma
            }
        };
        Ok(entry(name, false, size, "space-file", true))
    }

    fn stat(&self, book: &Book, me: &Me, found: Found) -> Res<Value> {
        let (path, mut data) = match found {
            Found::Place(address, only) => {
                let mut data = match self.sealed.about.place(&address) {
                    Some(place) => self.place_entry(me, &place.name, &address, place),
                    None => self.own_entry(),
                };
                let last = book.things.iter().filter(|kept| kept.place == address);
                data["modified"] = last.map(|kept| kept.at_ms / 1000).max().into();
                let only = only.iter().map(|(name, value)| format!("/{name}={value}"));
                (format!("{address}{}", only.collect::<String>()), data)
            }
            Found::Under(place, under) => {
                let readonly = !me.may(May::Add, &place);
                let data = entry(&under, true, 0, "space-folder", readonly);
                (format!("{place}/{under}"), data)
            }
            Found::Thing(at) => {
                let kept = &book.things[at];
                let data = thing_entry(me, &kept.item, kept);
                (format!("{}/{}", kept.place, kept.item), data)
            }
            Found::Homes(place, only, name) => {
                let data = self.homes_entry(book, me, &place, &only, name)?;
                (format!("{place}/{name}"), data)
            }
        };
        let path = path.trim_matches('/');
        data["path"] = format!("localhost://WebSpaces/{}/{path}", self.name())
            .trim_end_matches('/')
            .into();
        data["address"] = format!("{}://{path}", self.name()).into();
        Ok(data)
    }

    fn bytes(&self, kept: &Kept) -> Res<Vec<u8>> {
        if kept.thing == Thing::Folder {
            return no("invalid", say!("server.this_is_a_place_not_a_file"));
        }
        Ok(self.room.read_file(&in_room(kept.number)?)?.to_vec())
    }

    fn rows<'a>(
        &self,
        book: &'a Book,
        place: &str,
        only: &BTreeMap<String, String>,
    ) -> Res<Vec<&'a Kept>> {
        let mut found = Vec::new();
        for kept in in_order(book, place) {
            if only.is_empty() || fits(&self.row(kept)?, only) {
                found.push(kept);
            }
        }
        Ok(found)
    }

    fn row(&self, kept: &Kept) -> Res<Row> {
        match serde_json::from_slice(&self.bytes(kept)?) {
            Ok(row) => Ok(row),
            Err(_) => no(
                "unavailable",
                say!("server.a_row_of_this_table_cannot_be_read"),
            ),
        }
    }

    /// What stands before and after the things in the one file of a place.
    fn around(&self, place: &str, left_out: usize) -> (String, &'static str) {
        let place = self.sealed.about.place(place);
        let earlier = "earlier ones are in files of their own";
        match place.map(|place| (place.kind, &place.title)) {
            Some((Kind::Table, _)) => match left_out {
                0 => ("[\n".into(), "\n]\n"),
                left => (format!("[\n{{\"left_out\":{left}}},\n"), "\n]\n"),
            },
            Some((_, title)) => match left_out {
                0 => (format!("{title}\n\n"), ""),
                left => (format!("{title}\n({left} {earlier})\n\n"), ""),
            },
            None => (String::new(), ""),
        }
    }

    /// A whole channel as one text, or a whole table as one JSON file.
    fn whole(&self, book: &Book, place: &str, only: &BTreeMap<String, String>) -> Res<Vec<u8>> {
        let is_table = self
            .sealed
            .about
            .place(place)
            .is_some_and(|place| place.kind == Kind::Table);
        let things = self.rows(book, place, only)?;
        let left_out = things.len().saturating_sub(NEWEST);
        let (before, after) = self.around(place, left_out);
        let mut whole = before.into_bytes();
        for (at, kept) in things[left_out..].iter().enumerate() {
            let bytes = self.bytes(kept)?;
            let line = in_all(kept.thing, kept.at_ms, &kept.label, &bytes);
            // Each row counts the comma behind it. The last one has none.
            let last = is_table && at + 1 == things.len() - left_out;
            let end = line.len() - if last { 2 } else { 0 };
            whole.extend_from_slice(&line.as_bytes()[..end]);
        }
        whole.extend_from_slice(after.as_bytes());
        Ok(whole)
    }

    /// What can be done here, in the form that a program or an agent reads.
    fn for_programs(&self) -> Vec<u8> {
        let about = &self.sealed.about;
        let version = self.let_in.came.as_ref().map(|came| came.version.as_str());
        let form = json!({
            "schema": "elastos.interface/v1",
            "publisher_did": self.sealed.operator,
            "about": about,
            "interface": super::offer::interface(about, version.unwrap_or("1.0.0")),
        });
        form.to_string().into_bytes()
    }

    /// The text that tells a member where they are, who made it and who reads it.
    fn about(&self, book: &Book, me: &Me, address: &str) -> Res<String> {
        let about = &self.sealed.about;
        let mut lines = vec![format!("{} ({}://)", about.title, about.name)];
        if !about.about.is_empty() {
            lines.push(about.about.clone());
        }
        if let Some(place) = about.place(address) {
            lines.extend([String::new(), format!("{} ({address})", place.title)]);
            if !place.rules.is_empty() {
                lines.push(place.rules.clone());
            }
            if place.kind == Kind::Table {
                let columns = place.columns.iter().map(|column| {
                    let optional = if column.optional {
                        ", may be left out"
                    } else {
                        ""
                    };
                    let kind = match column.kind {
                        elastos_webspace::ColumnKind::Text => "text",
                        elastos_webspace::ColumnKind::Number => "number",
                        elastos_webspace::ColumnKind::YesNo => "yes or no",
                    };
                    format!("{} ({kind}{optional})", column.name)
                });
                let columns: Vec<_> = columns.collect();
                lines.push(format!(
                    say!("server.each_row_columns"),
                    columns = columns.join(", ")
                ));
            }
        }
        lines.extend([
            String::new(),
            format!("Operator: {}", self.sealed.operator),
            say!("server.its_program_is_told_names_sizes_and_counts_it").into(),
        ]);
        if !about.everybody.is_empty() {
            lines.push(super::offer::everybody(&about.everybody).into());
        }
        lines.extend(["Members with a key here:".into()]);
        let now = (self.clock)() / 1000;
        let keys = files::keys(&self.home, &self.let_in, now).unwrap_or_default();
        let inside = |key: &MemberKey| {
            let places = about.all_places();
            let mut below = places.iter().filter(|(other, _)| {
                address.is_empty() || other.starts_with(&format!("{address}/"))
            });
            key.covers(address) || below.any(|(other, _)| key.covers(other))
        };
        for key in keys.iter().filter(|key| inside(key)) {
            let may = key.may.iter().map(|may| match may {
                May::Read => "read",
                May::Add => "put in",
                May::Remove => "take out what others put in",
            });
            let may: Vec<_> = may.collect();
            let until = &shown(key.until * 1000)[..10];
            let who = label(&key.name, &key.holder);
            lines.push(format!("  {who}: {}, until {until}", may.join(", ")));
        }
        lines.extend([
            String::new(),
            format!(
                say!("server.what_you_put_in_is_also_in_your_documents_in"),
                name = about.name
            ),
            say!("server.for_a_program_or_an_agent_the_same_stands_in").into(),
        ]);
        if let Some(back) = book.back.get(&me.person) {
            for (path, why) in &back.not {
                let path = folder_of(path).unwrap_or(path);
                lines.push(format!("Did not come back from there: {path}. {why}"));
            }
            if !back.done {
                lines.push(say!("server.more_of_it_is_coming_back_look_again_in_a").into());
            }
        }
        lines.push(String::new());
        Ok(lines.join("\n"))
    }

    fn write(&self, book: &mut Book, me: &Me, text: &str, body: &Value) -> Res<Value> {
        let asks = |name: &&str| !body[name].is_null() && body[name] != false;
        let parts = ["append", "offset", "length", "ranged", "if_revision"];
        if parts.iter().any(asks) {
            return no(
                "operation_not_allowed",
                say!("server.put_in_a_whole_file_a_webspace_does_not"),
            );
        }
        let Ok(bytes) = crate::resource_bridge::request_content_bytes(body) else {
            return no("invalid_content", say!("server.there_is_nothing_to_put_in"));
        };
        let (place, asked) = self.where_to(text)?;
        let create_only = body["create_only"] == true;
        if create_only && thing_at(book, me, place, asked).is_some() {
            return no(
                "conflict",
                say!("server.there_is_something_with_this_name_already"),
            );
        }
        let new = New {
            place,
            asked,
            bytes: &bytes,
            from_copy: None,
        };
        let at = self.put(book, me, new)?;
        let kept = &book.things[at];
        Ok(json!({
            "bytes_written": bytes.len(),
            "name": kept.item,
            "path": format!("localhost://WebSpaces/{}/{}/{}", self.name(), kept.place, kept.item),
        }))
    }

    /// The place that a person puts something into, and the name they gave it.
    /// The program is not asked, so it cannot lead it to another place.
    fn where_to<'t>(&self, text: &'t str) -> Res<(&'t str, &'t str)> {
        match self.sealed.about.split(text) {
            Some((place, rest)) if place.kind != Kind::Group && !rest.is_empty() => {
                Ok((address_before(text, rest), rest))
            }
            _ => no(
                "invalid",
                say!("server.open_one_of_the_places_first_and_put_it_in"),
            ),
        }
    }

    fn put(&self, book: &mut Book, me: &Me, new: New<'_>) -> Res<usize> {
        let New {
            place,
            asked,
            bytes,
            from_copy,
        } = new;
        let Some(kind) = self.sealed.about.place(place).map(|place| place.kind) else {
            return no("not_found", say!("server.there_is_no_such_place_here"));
        };
        if !me.may(May::Add, place) {
            return no(
                "denied",
                say!("server.your_key_does_not_let_you_put_anything_in"),
            );
        }
        if let Err(why) = check_item(asked) {
            return no(
                "invalid",
                format!(say!("server.choose_another_name_why"), why = why),
            );
        }
        let now = (self.clock)();
        let sum: [u8; 32] = Sha256::digest(bytes).into();
        let (thing, most) = match kind {
            Kind::Folder => (Thing::File, MAX_THING_BYTES),
            Kind::Channel => (Thing::Message, MAX_MESSAGE_BYTES),
            Kind::Table => (Thing::Row, elastos_webspace::MAX_ROW_BYTES),
            Kind::Group => {
                return no(
                    "invalid",
                    say!("server.open_one_of_the_places_in_this_group_first"),
                )
            }
        };
        if bytes.len() > most {
            return no(
                "invalid",
                format!(
                    say!("server.this_is_too_large_up_to_most_bytes_fit_here"),
                    most = most
                ),
            );
        }
        if kind == Kind::Channel && !is_message(bytes) {
            return no(
                "invalid",
                say!("server.a_message_is_plain_text_and_it_is_not_empty"),
            );
        }
        if let (Kind::Table, Some(place)) = (kind, self.sealed.about.place(place)) {
            if let Err(why) = place.row(bytes) {
                return no(
                    "invalid",
                    format!(say!("server.this_row_does_not_fit_why"), why = why),
                );
            }
        }
        // A second try of the same thing makes no second thing.
        let same = |kept: &Kept| {
            kept.place == place
                && kept.person == me.person
                && kept.sum == sum
                && kept.thing == thing
        };
        let again = book.things.iter().position(|kept| match kind {
            Kind::Folder => same(kept) && kept.item == asked,
            _ if from_copy.is_some() => same(kept) && kept.item == asked,
            _ => same(kept) && kept.asked == asked && now < kept.at_ms + SECOND_TRY_MS,
        });
        if let Some(at) = again {
            return Ok(at);
        }
        let mut old = None;
        if kind == Kind::Folder {
            match thing_at(book, me, place, asked) {
                Some(Found::Thing(at)) if book.things[at].person == me.person => old = Some(at),
                Some(_) => {
                    return no(
                        "conflict",
                        say!("server.there_is_something_with_this_name_already"),
                    )
                }
                None => {}
            }
            if inside_a_file(book, place, asked) {
                return no(
                    "conflict",
                    say!("server.there_is_a_file_with_the_name_of_this_folder"),
                );
            }
        }
        let at_ms = from_copy.unwrap_or(now);
        let (item, at_ms) = match kind {
            Kind::Folder => (asked.to_string(), at_ms),
            _ => free_name(book, place, at_ms, &me.label, kind),
        };
        self.ask_to_add(book, me, (place, asked), (thing, bytes.len() as u64), old)?;
        let copy = match from_copy {
            Some(_) => format!("{place}/{asked}"),
            None => format!("{place}/{item}"),
        };
        let own = from_copy.is_none().then_some(bytes);
        let number = self.hold(book, me, &copy, bytes, own, old.is_some())?;
        let kept = Kept {
            number,
            place: place.to_string(),
            item,
            thing,
            person: me.person.clone(),
            by: me.did.clone(),
            label: me.label.clone(),
            at_ms,
            size: bytes.len() as u64,
            in_all: in_all(thing, at_ms, &me.label, bytes).len() as u64,
            asked: asked.to_string(),
            sum,
            copy,
        };
        match old {
            Some(at) => {
                let before = std::mem::replace(&mut book.things[at], kept);
                self.clear(book, Some(before.number));
                Ok(at)
            }
            None => {
                book.things.push(kept);
                Ok(book.things.len() - 1)
            }
        }
    }

    /// Put something in the sealed space, and then save the member's `own` copy
    /// when it is not there yet. Each time this takes a new number. So whatever
    /// fails, the thing that was there before is as it was, here and in Documents,
    /// and nobody finds what has no copy.
    fn hold(
        &self,
        book: &mut Book,
        me: &Me,
        copy: &str,
        bytes: &[u8],
        own: Option<&[u8]>,
        replaces: bool,
    ) -> Res<u64> {
        let number = book.next;
        book.next += 1;
        let held = in_room(number)
            .and_then(|file| Ok(self.room.write_file(&file, bytes)?))
            .and_then(|()| {
                let kept = match own {
                    Some(own) if replaces => {
                        self.persons.replace(&me.person, self.name(), copy, own)
                    }
                    Some(own) => self.persons.keep(&me.person, self.name(), copy, own),
                    None => Ok(()),
                };
                kept.or_else(|error| {
                    tracing::warn!("an own copy for {} is not saved: {error:#}", self.name());
                    no(
                        "unavailable",
                        say!("server.your_own_copy_could_not_be_saved_in_your"),
                    )
                })
            });
        if held.is_err() {
            self.clear(book, Some(number));
        }
        held.map(|()| number)
    }

    /// Remove what no name leads to any more from the sealed space. What cannot
    /// be removed now is tried again at every request.
    fn clear(&self, book: &mut Book, number: Option<u64>) {
        book.gone.extend(number);
        book.gone.retain(|number| {
            let file = EnclaveRelPath::parse(&number.to_string());
            match file.and_then(|file| self.room.remove_file(&file)) {
                Ok(()) | Err(EnclaveError::NotFound) => false,
                Err(error) => {
                    tracing::warn!("a file in {} is not removed yet: {error}", self.name());
                    true
                }
            }
        });
    }

    /// The operator's rule for one new thing. `old` is the one it replaces.
    fn ask_to_add(
        &self,
        book: &Book,
        me: &Me,
        (place, asked): (&str, &str),
        (thing, size): (Thing, u64),
        old: Option<usize>,
    ) -> Res<()> {
        let now = (self.clock)();
        let mut count = Count::default();
        let mut newest = None;
        let here = book.things.iter().enumerate();
        for (_, kept) in here.filter(|(at, kept)| kept.place == place && Some(*at) != old) {
            count.all += 1;
            if kept.person == me.person {
                count.mine += 1;
                newest = newest.max(Some(kept.at_ms));
            }
        }
        count.seconds_since_mine = newest.map(|at| now.saturating_sub(at) / 1000);
        let named = matches!(thing, Thing::File | Thing::Folder);
        let ask = Ask::Add {
            place: place.to_string(),
            item: if named { asked } else { "" }.to_string(),
            thing,
            size,
            who: self.who(me),
            count,
        };
        match self.ask(&ask)? {
            Answer::Yes => Ok(()),
            _ => self.broken("did not say yes or no"),
        }
    }

    /// Make a folder, or bring one back that a member made at `from_copy`.
    fn mkdir(&self, book: &mut Book, me: &Me, text: &str, from_copy: Option<u64>) -> Res<Value> {
        let (place, asked) = self.where_to(text)?;
        let kind = self.sealed.about.place(place).map(|place| place.kind);
        if kind != Some(Kind::Folder) {
            return no("invalid", say!("server.this_place_holds_no_folders"));
        }
        if !me.may(May::Add, place) {
            return no(
                "denied",
                say!("server.your_key_does_not_let_you_put_anything_in"),
            );
        }
        if let Err(why) = check_item(asked) {
            return no(
                "invalid",
                format!(say!("server.choose_another_name_why"), why = why),
            );
        }
        // What was in the folder can be back before the folder itself.
        let is_there = match from_copy {
            Some(_) => index_at(book, me, place, asked).is_some(),
            None => thing_at(book, me, place, asked).is_some(),
        };
        if is_there || inside_a_file(book, place, asked) {
            return no(
                "conflict",
                say!("server.there_is_something_with_this_name_already"),
            );
        }
        self.ask_to_add(book, me, (place, asked), (Thing::Folder, 0), None)?;
        let copy = format!("{place}/{asked}/{FOLDER}");
        let own = from_copy.is_none().then_some(FOLDER_SAYS.as_bytes());
        // An empty folder takes a place in the sealed space too, so their
        // number has the same limit.
        let number = self.hold(book, me, &copy, b"", own, false)?;
        book.things.push(Kept {
            number,
            place: place.to_string(),
            item: asked.to_string(),
            thing: Thing::Folder,
            person: me.person.clone(),
            by: me.did.clone(),
            label: me.label.clone(),
            at_ms: from_copy.unwrap_or_else(|| (self.clock)()),
            size: 0,
            in_all: 0,
            asked: asked.to_string(),
            sum: [0; 32],
            copy,
        });
        Ok(json!({"created": asked}))
    }

    /// Take a thing out. Whoever put it in may always do that, also without a
    /// key, and the program is not asked.
    fn take_out(&self, book: &mut Book, me: &Me, text: &str) -> Res<Value> {
        let (place, item) = self.where_to(text)?;
        let Some(at) = index_at(book, me, place, item) else {
            return no(
                "not_found",
                say!("server.there_is_nothing_with_this_name_here_to_take"),
            );
        };
        let kept = &book.things[at];
        if kept.person != me.person {
            if !me.may(May::Remove, place) {
                return no(
                    "denied",
                    say!("server.only_the_member_who_put_this_in_can_take_it"),
                );
            }
            // As when it was put in: Home's name for a message has a member's in it.
            let named = matches!(kept.thing, Thing::File | Thing::Folder);
            let ask = Ask::TakeOut {
                place: place.to_string(),
                item: if named { &kept.item } else { "" }.to_string(),
                who: self.who(me),
            };
            if self.ask(&ask)? != Answer::Yes {
                return self.broken("did not say yes or no");
            }
        }
        if kept.thing == Thing::Folder {
            let below = format!("{}/", kept.item);
            let mut all = book.things.iter();
            if all.any(|other| other.place == place && other.item.starts_with(&below)) {
                return no("conflict", say!("server.this_folder_is_not_empty"));
            }
        }
        // A copy that stays among the others would come back. When it cannot be
        // moved, nothing changed. When it is moved, the thing is out.
        self.set_aside(&kept.person, &kept.copy)?;
        let kept = book.things.remove(at);
        self.clear(book, Some(kept.number));
        Ok(json!({"taken_out": kept.item}))
    }

    fn set_aside(&self, person: &str, copy: &str) -> Res<()> {
        self.persons
            .set_aside(person, self.name(), copy)
            .map_err(|error| {
                tracing::warn!("an own copy for {} was not moved: {error:#}", self.name());
                Refusal {
                    code: "unavailable",
                    words: say!("server.the_copy_in_documents_could_not_be_moved_so").into(),
                }
            })
    }

    /// Put a member's own copies in again, once in a stay, when they first come.
    /// Their key and the rules count as for anything new. A slow program makes
    /// this take several requests, and never keeps one waiting for all of it.
    fn bring_back(&self, book: &mut Book, me: &Me) {
        if !me.comes_in() || book.back.get(&me.person).is_some_and(|back| back.done) {
            return;
        }
        let mut copies = match self.persons.copies(&me.person, self.name()) {
            Ok(copies) => copies,
            Err(error) => {
                // Not noted as done, so the next request tries again.
                tracing::warn!("own copies for {} are not read: {error:#}", self.name());
                return;
            }
        };
        let (started, mut tried) = ((self.clock)(), false);
        let mut back = book.back.remove(&me.person).unwrap_or_default();
        for copy in &mut copies.found {
            let name = copy.path.rsplit('/').next().unwrap_or_default();
            copy.at_ms = stamped(name).unwrap_or(copy.at_ms);
        }
        copies
            .found
            .sort_by(|a, b| (a.at_ms, &a.path).cmp(&(b.at_ms, &b.path)));
        back.done = true;
        for copy in copies.found {
            let is_in = |kept: &Kept| kept.person == me.person && kept.copy == copy.path;
            if back.not.contains_key(&copy.path) || book.things.iter().any(is_in) {
                continue;
            }
            // However slow it is, every request brings at least one back.
            if tried && (self.clock)().saturating_sub(started) > BACK_LASTS_MS {
                back.done = false;
                break;
            }
            tried = true;
            let put = self.where_to(&copy.path).and_then(|(place, asked)| {
                if back.broken >= MOST_BROKEN {
                    return self.broken("gave no answer before");
                }
                if let Some(folder) = folder_of(&copy.path) {
                    return self.mkdir(book, me, folder, Some(copy.at_ms)).map(drop);
                }
                let new = New {
                    place,
                    asked,
                    bytes: &copy.bytes,
                    from_copy: Some(copy.at_ms),
                };
                self.put(book, me, new).map(drop)
            });
            if let Err(refusal) = put {
                back.broken += usize::from(refusal.code == BROKEN);
                back.not.insert(copy.path, refusal.words);
            }
        }
        if let Some(left_out) = copies.left_out {
            back.not.insert("Everything else".into(), left_out);
        }
        book.back.insert(me.person.clone(), back);
    }
}

fn in_room(number: u64) -> Res<EnclaveRelPath> {
    Ok(EnclaveRelPath::parse(&number.to_string())?)
}

/// The folder that a member made, when this copy stands for one.
fn folder_of(copy: &str) -> Option<&str> {
    copy.strip_suffix(FOLDER)?.strip_suffix('/')
}

/// The part of `text` before `rest`, without the `/` between them.
fn address_before<'t>(text: &'t str, rest: &str) -> &'t str {
    text[..text.len() - rest.len()].trim_end_matches('/')
}

/// `Ana-k3Fz`: the name on the key and the end of the identity, so two members
/// with one name are two.
fn label(name: &str, did: &str) -> String {
    let end = did.len().saturating_sub(4);
    format!("{name}-{}", did.get(end..).unwrap_or_default())
}

/// A person's own name as a part of a file's name: without what a path or a
/// screen would read as something else.
fn name_in_a_path(name: &str) -> String {
    let name = clean_words(name, 40).replace(['/', '\\'], "-");
    match check_item(&name) {
        Ok(()) => name,
        Err(_) => "Member".into(),
    }
}

fn is_message(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|text| {
        !text.trim().is_empty()
            && text
                .lines()
                .filter(|line| !line.is_empty())
                .all(|line| clean_words(line, usize::MAX) == line.trim())
    })
}

/// The things of a place, oldest first.
fn in_order<'a>(book: &'a Book, place: &str) -> Vec<&'a Kept> {
    let mut things: Vec<_> = book.things.iter().filter(|it| it.place == place).collect();
    things.sort_by(|a, b| (a.at_ms, &a.item).cmp(&(b.at_ms, &b.item)));
    things
}

/// Where the thing with this name stands in the book. A member finds a message
/// of theirs also by the name that they gave it.
fn index_at(book: &Book, me: &Me, place: &str, item: &str) -> Option<usize> {
    let named = |kept: &Kept| kept.place == place && kept.item == item;
    let asked = |kept: &Kept| {
        let gets_a_name = matches!(kept.thing, Thing::Message | Thing::Row);
        kept.place == place && kept.asked == item && kept.person == me.person && gets_a_name
    };
    let things = &book.things;
    (things.iter().position(named)).or_else(|| things.iter().rposition(asked))
}

/// The thing with this name, or the folder that others are in.
fn thing_at(book: &Book, me: &Me, place: &str, item: &str) -> Option<Found> {
    let folder = || Found::Under(place.to_string(), item.to_string());
    if let Some(at) = index_at(book, me, place, item) {
        return Some(match book.things[at].thing {
            Thing::Folder => folder(),
            _ => Found::Thing(at),
        });
    }
    let below = format!("{item}/");
    let inside = |kept: &Kept| kept.place == place && kept.item.starts_with(&below);
    book.things.iter().any(inside).then(folder)
}

/// Whether a name above `item` is a file.
fn inside_a_file(book: &Book, place: &str, item: &str) -> bool {
    book.things.iter().any(|kept| {
        let rest = item.strip_prefix(&kept.item);
        kept.place == place
            && kept.thing != Thing::Folder
            && rest.is_some_and(|rest| rest.starts_with('/'))
    })
}

/// A name of Home's for a message or a row, and the moment in it.
fn free_name(book: &Book, place: &str, mut at_ms: u64, label: &str, kind: Kind) -> (String, u64) {
    let ending = if kind == Kind::Table { "json" } else { "txt" };
    loop {
        let name = format!("{} {label}.{ending}", stamp(at_ms));
        if !(book.things.iter()).any(|kept| kept.place == place && kept.item == name) {
            return (name, at_ms);
        }
        at_ms += 1;
    }
}

/// A thing as it stands in the one file of its channel or table. Another line of
/// a message is moved in, so it cannot look like somebody else's.
fn in_all(thing: Thing, at_ms: u64, label: &str, bytes: &[u8]) -> String {
    match thing {
        Thing::Message => {
            let text = String::from_utf8_lossy(bytes);
            let text = text.trim().lines().collect::<Vec<_>>().join("\n    ");
            format!("{} {label}: {text}\n", shown(at_ms))
        }
        Thing::Row => {
            let row: Row = serde_json::from_slice(bytes).unwrap_or_default();
            let line = json!({"at": shown(at_ms), "by": label, "row": row});
            format!("{line},\n")
        }
        Thing::File | Thing::Folder => String::new(),
    }
}

fn fits(row: &Row, only: &BTreeMap<String, String>) -> bool {
    only.iter().all(|(name, wanted)| match row.get(name) {
        Some(Value::String(text)) => text.to_lowercase() == wanted.to_lowercase(),
        Some(value) => serde_json::from_str::<Value>(wanted).is_ok_and(|it| it == *value),
        None => false,
    })
}

/// The fields that Library and apps know from every other WebSpace.
fn entry(name: &str, is_dir: bool, size: u64, kind: &str, readonly: bool) -> Value {
    json!({
        "name": name, "is_file": !is_dir, "is_dir": is_dir, "size": size, "kind": kind,
        "readonly": readonly, "resolver": "builtin", "resolver_state": "resolved",
        "cache_state": "content_cached", "access_policy": "member-key",
    })
}

fn thing_entry(me: &Me, name: &str, kept: &Kept) -> Value {
    let kind = match kept.thing {
        Thing::File => "space-file",
        Thing::Folder => "space-folder",
        Thing::Message => "space-message",
        Thing::Row => "space-row",
    };
    let readonly = kept.person != me.person && !me.may(May::Remove, &kept.place);
    let mut entry = entry(name, false, kept.size, kind, readonly);
    entry["by"] = kept.by.as_str().into();
    entry["by_name"] = kept.label.as_str().into();
    entry["created"] = (kept.at_ms / 1000).into();
    entry["modified"] = (kept.at_ms / 1000).into();
    entry
}
