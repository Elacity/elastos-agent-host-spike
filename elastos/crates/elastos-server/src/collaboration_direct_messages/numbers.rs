//! Elastos Numbers in Home (`docs/ELASTOS_NUMBERS.md`). Off until the owner sets
//! `elastos_numbers`; without it this file answers nothing and asks nothing.
//!
//! A person's device asks one book: the one of this Home, the one of another
//! Home over the same private plane as an app's message, or the one of the
//! connection module in use. The crate `elastos-number` decides what the book
//! says and what this Home believes of an answer.
//!
//! A number finds a person. It gives no right to reach them: `app_inbox` sends
//! only to a verified contact, with a number as without one. The device may be a
//! newer one than the contact's Profile here names, because the same person's
//! key signed a newer Profile that names it. A message from that device is taken
//! for the same reason: [`newer_profile_names`].
//!
//! Whoever sends, asks or hands over goes by what the book says at that moment.
//! What Home remembers is for the screen, and [`known`] can only refuse.

use super::app_inbox::{verified_device, Refusal, NOT_VERIFIED};
use super::*;
use crate::collaboration_contact_store::profile_order;
use crate::collaboration_profile_authority::{
    verify_signed_profile_document, SignedCollaborationProfileDocument,
    COLLABORATION_ENDPOINT_PURPOSE,
};
use crate::config_file::{number_keeper, NumberKeeper, NUMBERS_KEY};
use crate::connection_lines::person_key;
use crate::connection_module::{self, InUseNow};
use elastos_number::{
    from_wire, read_card, read_found, still_offered, to_wire, Answer, Ask, BadNumber, Book, Card,
    ElastosNumber, Found, LocalIssuer, NumberAddress, Offer, Profile, Refused, Said, Signed,
    HERE_SECS,
};
use serde_json::Value;
use std::time::{Duration, Instant};

mod known;
#[cfg(unix)]
mod news;

pub(super) const NUMBER_ASK_OP: &str = "number_ask";
/// The service of an address that `send` answers. Other services come later.
const MESSAGING: &str = "messaging";

const OWN_SCHEMA: &str = "elastos.number.own/v1";
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// For one question. It lies inside the time that an app waits for `send`.
const ASK_WAIT: Duration = Duration::from_secs(4);
/// How often a device says "here", and how soon again when nobody heard it.
const HERE_AGAIN: Duration = Duration::from_secs(30 * 60);
const HERE_RETRY: Duration = Duration::from_secs(60);
/// While People is open it shows its person's number as the book had it at most
/// this long ago, and Home asks again after so long. Whoever opens it is not
/// shown what was so a minute ago for longer than one answer takes.
#[cfg(unix)]
const OWN_HOLDS: Duration = Duration::from_secs(90);
#[cfg(unix)]
const OWN_AGAIN: Duration = Duration::from_secs(60);
#[cfg(unix)]
const OWN_OPENED: Duration = Duration::from_secs(5);
/// Lookups of numbers that nobody has, for one person in one hour.
const MISSES: u32 = 30;
/// Of these, the ones that a single app can use up.
const APP_MISSES: u32 = 10;
const MISSES_IN: Duration = Duration::from_secs(3600);

const NOBODY_YOU_KNOW: Refusal = (
    "rejected",
    "this number leads to none of your verified contacts",
);
const OTHER_SERVICE: Refusal = ("rejected", "this Home sends messages only by number");
const NOT_LOOKED_UP: Refusal = ("unreachable", "the number could not be looked up now");
#[cfg(unix)]
const NOT_THERE: Refusal = (
    "unreachable",
    "this person cannot be reached by their number now",
);
const LEADS_ELSEWHERE: Refusal = (
    "rejected",
    say!("server.this_number_suddenly_leads_to_somebody_else_in_app"),
);

const SWITCHED_OFF: &str = say!("server.elastos_numbers_are_off_on_this_home");
const NO_PROFILE: &str = say!("server.create_your_profile_in_people_first");
const BAD_SWITCH: &str = say!("server.the_setting_elastos_numbers_cannot_be_read_it");
const NO_CONNECTION: &str = say!("server.home_has_no_connection_now");
const NO_BOOK: &str = say!("server.the_connection_in_use_keeps_no_numbers");

/// Why a typed text is no number, for a person.
fn told_of(bad: BadNumber) -> &'static str {
    match bad {
        BadNumber::Letters => say!("server.a_number_has_digits_only"),
        BadNumber::Length => say!("server.a_number_has_8_or_12_digits"),
        BadNumber::Spelling => say!("server.a_number_is_written_in_groups_of_four_like"),
        BadNumber::Mistyped => say!("server.this_number_has_a_typing_mistake"),
    }
}

/// [`Refused::words`], for a person who reads another language too.
fn told(why: Refused) -> &'static str {
    match why {
        Refused::Unknown => say!("server.nobody_has_this_number"),
        Refused::GivenBack => say!("server.this_number_is_not_in_use_any_more"),
        Refused::NotYours => say!("server.this_number_belongs_to_somebody_else"),
        Refused::OldDevice => say!("server.this_person_has_moved_to_a_newer_device"),
        Refused::Clock => say!("server.the_clocks_of_the_two_homes_differ_too_much"),
        Refused::HasNumber => say!("server.give_back_the_number_you_have_first"),
        Refused::TooMany => say!("server.take_one_of_the_numbers_again_that_you_gave"),
        Refused::Full => say!("server.there_is_no_free_number_at_the_moment"),
        Refused::NotAccepted => say!("server.the_home_that_keeps_the_numbers_does_not_know"),
        Refused::TooOften => say!("server.too_many_numbers_that_nobody_has_try_again_in"),
        Refused::Older => say!("server.this_number_has_changed_since_look_again"),
        Refused::Changed => {
            say!("server.this_number_suddenly_leads_to_somebody_else")
        }
        Refused::Unsaid => say!("server.nobody_has_confirmed_lately_that_this_number"),
        Refused::Unreadable | Refused::NoAnswer => {
            say!("server.the_number_could_not_be_looked_up_now")
        }
    }
}

/// Books and the list of own numbers are read, changed and written whole.
static FILES: Mutex<()> = Mutex::new(());

/// By person, and then by [`Desk::book`].
type Key = (String, String);

#[derive(Default)]
pub(super) struct Memory {
    misses: BTreeMap<String, (Instant, u32)>,
    own: BTreeMap<Key, Heard>,
    #[cfg(unix)]
    book: Arc<tokio::sync::Mutex<Option<news::Selection>>>,
    /// See [`CollaborationDirectMessageService::alone`].
    alone: BTreeMap<String, Arc<tokio::sync::Mutex<()>>>,
}

/// What the book last said of one person, for the screen. Nothing is decided by
/// it, and only [`CollaborationDirectMessageService::keep`] writes it.
#[derive(Clone, Default)]
struct Heard {
    /// When, and which number they have in use there.
    last: Option<(Instant, Option<ElastosNumber>)>,
    offers: Vec<Offer>,
    /// Nobody answered since.
    silent: bool,
    here: Option<Here>,
    /// When Home last asked for People.
    #[cfg(unix)]
    asked: Option<Instant>,
    /// The checked local card for Home events only. None means unreadable.
    #[cfg(unix)]
    saved: Option<(PathBuf, Option<ElastosNumber>)>,
}

/// When a person's device says "here" again, and for which Profile it did.
#[derive(Clone)]
struct Here {
    revision: u64,
    again: Instant,
    problem: Option<Refused>,
}

/// The book that this Home asks now, and whose signature a card needs.
#[derive(Clone)]
struct Desk {
    keeper: NumberKeeper,
    connection: String,
    issuer: String,
}

impl Desk {
    /// One connection can have the books of several issuers.
    fn book(&self) -> String {
        format!("{} {}", self.connection, self.issuer)
    }
}

/// What a person did with numbers, by [`Desk::book`]. The books are the record;
/// this lets Home show a number and say "here" without asking first.
#[derive(Serialize, Deserialize)]
struct Own {
    schema: String,
    people: BTreeMap<String, BTreeMap<String, Mine>>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Mine {
    card: Option<Signed>,
    /// Given back by this person. Only they can take one of these again.
    resting: Vec<ElastosNumber>,
    /// The turn of each that rests. One without was given back before there
    /// were turns.
    #[serde(default)]
    turns: BTreeMap<ElastosNumber, u64>,
    /// Who may take the number in use.
    #[serde(default)]
    offered_to: Option<String>,
}

impl Mine {
    fn rest(&mut self, number: ElastosNumber, turn: u64) {
        self.resting.retain(|known| *known != number);
        self.resting.push(number.clone());
        self.turns.insert(number, turn);
    }

    fn rests_no_more(&mut self, number: &ElastosNumber) {
        self.resting.retain(|known| known != number);
        self.turns.remove(number);
    }

    fn turn(&self, number: &ElastosNumber) -> u64 {
        self.turns.get(number).copied().unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NumberAsk {
    op: String,
    said: Said,
}

/// What System shows.
#[derive(Debug, Default, Serialize)]
pub(crate) struct NumberView {
    pub(crate) on: bool,
    pub(crate) number: Option<ElastosNumber>,
    pub(crate) resting: Vec<ElastosNumber>,
    /// The number is registered nowhere.
    pub(crate) stand_in: bool,
    /// This Home keeps the book. Other Homes set `elastos_numbers` to this.
    pub(crate) keeper_id: Option<String>,
    pub(crate) problem: Option<String>,
    /// The keeper is silent, and this is what they said then (Unix seconds).
    pub(crate) known_at: Option<u64>,
    /// Home could not read what this person has. That is not the same as nothing.
    pub(crate) unread: bool,
    pub(crate) offered_to: Option<Person>,
    pub(crate) offers: Vec<Offered>,
    /// To whom the number can be passed on.
    pub(crate) contacts: Vec<Person>,
    /// Only for the owner of this Home.
    pub(crate) switch: Option<Switch>,
    /// Only in the answer to "Give it back": they can take it again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rests: Option<bool>,
}

/// A contact, by a name for this page that is no address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Person {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct Offered {
    pub(crate) number: ElastosNumber,
    pub(crate) name: Option<String>,
    /// Who offers it, by [`Person::id`]. Whoever takes it says whom they saw.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) from: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Switch {
    /// What `elastos_numbers` says now.
    pub(crate) now: String,
    /// The connection in use has a book.
    pub(crate) connection: bool,
}

/// The number of a person for People.
#[cfg(unix)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct OwnNumber {
    pub(crate) number: Option<String>,
    /// `false`: Home does not know now whether they have one, and which.
    pub(crate) known: bool,
}

/// Whose number it is, for the person who asks.
#[derive(Debug, Serialize)]
pub(crate) struct Whose {
    pub(crate) number: ElastosNumber,
    /// The person's own name for a contact, or the one that somebody gives
    /// themselves.
    pub(crate) name: Option<String>,
    pub(crate) contact: bool,
    /// The end of the ID, to compare. A name proves nothing.
    pub(crate) id_end: String,
    /// A number of somebody else whom this person knows, and that this one can
    /// be taken for.
    pub(crate) near: Option<Offered>,
    #[serde(skip)]
    pub(crate) person: String,
    /// It is the number of the one who asks.
    #[serde(skip)]
    own: bool,
    /// The book knows where this person is now.
    #[serde(skip)]
    placed: bool,
    /// [`shown_as`]. Whoever acts on the number says with it whom they saw.
    pub(crate) id: String,
}

impl Whose {
    /// The person to ask, when it is the one whom the asking one `saw` behind the
    /// number, where they were then. Oneself needs no look: nobody asks that one.
    pub(crate) fn whom_to_ask(self, saw: Option<&str>) -> Result<String, &'static str> {
        match saw {
            None if !self.own => Err(say!("server.look_first_who_has_this_number")),
            Some(saw) if !self.own && saw != self.id => Err(told(Refused::Older)),
            _ => Ok(self.person),
        }
    }
}

/// A person behind a number and their devices, by a name for `me` that is no
/// address.
fn shown_as(me: &str, found: &Found) -> String {
    let mut devices = found.devices.clone();
    devices.sort();
    person_key(me, &format!("{} {}", found.person, devices.join(" ")))
}

/// Why Home does not say whose number it is.
#[derive(Debug, Serialize)]
pub(crate) struct NotFound {
    #[serde(rename = "error")]
    pub(crate) words: &'static str,
    pub(crate) changed: Option<Changed>,
}

/// It led to somebody else before. The person decides with `id`.
#[derive(Debug, Serialize)]
pub(crate) struct Changed {
    pub(crate) number: ElastosNumber,
    pub(crate) before: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) id_end: String,
    pub(crate) id: String,
}

impl From<&'static str> for NotFound {
    fn from(words: &'static str) -> Self {
        Self {
            words,
            changed: None,
        }
    }
}

impl From<Refused> for NotFound {
    fn from(why: Refused) -> Self {
        told(why).into()
    }
}

/// The last letters of an ID, as People shows them.
fn end_of(id: &str) -> String {
    id[id.len().saturating_sub(6)..].to_string()
}

/// How the switch stands. A setting that cannot be read is shown as it is.
pub(crate) fn switch_now(data: &Path) -> Switch {
    let config = crate::config_file::read(data);
    let now = match config.as_ref().map(|table| table.get(NUMBERS_KEY)) {
        Ok(None) => "off".to_string(),
        Ok(Some(value)) => value.as_str().unwrap_or("?").to_string(),
        Err(_) => "?".to_string(),
    };
    Switch {
        now,
        connection: connection_module::keeps_numbers(data),
    }
}

/// Turns numbers on or off for this Home, as `elastos config set` does.
pub(crate) fn switch(data: &Path, to: &str) -> Result<(), &'static str> {
    let keeper = NumberKeeper::read(to)
        .map_err(|_| say!("server.this_is_not_the_id_of_a_home_system_on_the"))?;
    if keeper == Some(NumberKeeper::Connection) && !connection_module::keeps_numbers(data) {
        return Err(NO_BOOK);
    }
    let saved = crate::config_file::update(data, |table| {
        table.insert(NUMBERS_KEY.into(), to.into());
        Ok(())
    });
    saved.map_err(|error| {
        tracing::warn!("the switch for numbers cannot be saved: {error:#}");
        say!("server.home_could_not_save_your_change_try_again")
    })
}

/// Where a message goes.
pub(super) struct Recipient {
    pub(super) person: String,
    pub(super) devices: Vec<String>,
}

fn is_on(context: &DirectContext) -> bool {
    number_keeper(context.contact_store.data_root()).is_ok_and(|keeper| keeper.is_some())
}

/// The signed Profile that this person's device shows to a Home that refused
/// its message.
pub(super) fn profile_to_show(context: &DirectContext) -> Option<Value> {
    is_on(context)
        .then(|| serde_json::to_value(context.profile.signed_envelope()).ok())
        .flatten()
}

/// Whether `shown` is a Profile that this contact signed later than the one
/// Home has of them, and names this device.
pub(super) fn newer_profile_names(
    context: &DirectContext,
    contact: &str,
    shown: &Value,
    device: &str,
) -> bool {
    let shown = SignedCollaborationProfileDocument::deserialize(shown);
    let shown = shown.map(|shown| verify_signed_profile_document(&shown));
    let known = context.contact_store.accepted_profile(contact);
    let (Ok(Ok(shown)), Ok(Some(known))) = (shown, known) else {
        return false;
    };
    is_on(context)
        && shown.document().profile_did == contact
        && profile_order(&shown) > profile_order(&known)
        && shown.authorizes_endpoint(device)
}

/// The person's real signed Profile, as the crate reads it.
fn read_profile(signed: &Value) -> Option<Profile> {
    let signed = SignedCollaborationProfileDocument::deserialize(signed).ok()?;
    let verified = verify_signed_profile_document(&signed).ok()?;
    let document = verified.document();
    let endpoint = &document.collaboration_endpoint;
    (endpoint.purpose == COLLABORATION_ENDPOINT_PURPOSE).then(|| Profile {
        person: document.profile_did.clone(),
        name: document.display_name.clone(),
        key: verified.identity_step() as u64,
        revision: document.revision,
        signed_at: document.updated_at,
        devices: endpoint
            .bindings
            .iter()
            .map(|binding| binding.endpoint_did.clone())
            .collect(),
    })
}

fn folder(data: &Path) -> PathBuf {
    data.join("ElastOS/System/Numbers")
}

fn book_path(data: &Path, connection: &str) -> PathBuf {
    use sha2::Digest as _;
    let name = hex::encode(sha2::Sha256::digest(connection.as_bytes()));
    folder(data).join(format!("book-{}.json", &name[..16]))
}

fn own_path(data: &Path) -> PathBuf {
    folder(data).join("own.json")
}

/// `None` when there is no such file. A damaged one is an error, and nothing
/// is written over it.
fn read_file<T: serde::de::DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    let found = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        found => found?,
    };
    anyhow::ensure!(
        found.is_file() && found.len() <= MAX_FILE_BYTES,
        "{} is not a regular file of the usual size",
        path.display()
    );
    Ok(Some(serde_json::from_slice(&std::fs::read(path)?)?))
}

fn write_file(data: &Path, path: &Path, value: &impl Serialize) -> anyhow::Result<()> {
    crate::auth_state_files::ensure_regular_auth_parent(data, &folder(data))?;
    crate::auth_state_files::write_secret_json_atomic(path, value)
}

fn files() -> std::sync::MutexGuard<'static, ()> {
    FILES.lock().unwrap_or_else(|error| error.into_inner())
}

fn read_own(data: &Path) -> anyhow::Result<Own> {
    #[cfg(all(test, unix))]
    tests::count_read(data, "own");
    let own = read_file::<Own>(&own_path(data))?.unwrap_or_else(|| Own {
        schema: OWN_SCHEMA.into(),
        people: BTreeMap::new(),
    });
    anyhow::ensure!(own.schema == OWN_SCHEMA, "own numbers have another form");
    Ok(own)
}

fn mine(data: &Path, person: &str, book: &str) -> anyhow::Result<Mine> {
    let _one = files();
    let own = read_own(data)?;
    let of_person = own.people.get(person);
    Ok(of_person
        .and_then(|numbers| numbers.get(book))
        .cloned()
        .unwrap_or_default())
}

impl Memory {
    /// Whether this person may look up one more number that nobody has. `limit`
    /// is less for one app of theirs, which has a place of its own here.
    fn may_miss(&mut self, person: &str, limit: u32) -> bool {
        self.misses
            .retain(|_, (since, _)| since.elapsed() < MISSES_IN);
        self.misses
            .get(person)
            .is_none_or(|(_, count)| *count < limit)
    }

    fn missed(&mut self, person: &str) {
        let first = || (Instant::now(), 0);
        self.misses
            .entry(person.to_string())
            .or_insert_with(first)
            .1 += 1;
    }
}

/// This Home's own key, which can be in a process of its own. Each paper names
/// its person, and the keeper signs it for exactly that one.
struct Device(elastos_identity::DidSigner);

impl elastos_number::Signs for Device {
    fn name(&self) -> String {
        self.0.signer_did()
    }

    fn signature(&self, domain: &str, text: &str) -> String {
        let paper: Value = serde_json::from_str(text).unwrap_or_default();
        let person = paper["person"].as_str().unwrap_or_default();
        let signed = sign_in_domain(&self.0.on_behalf_of(person), domain, text.as_bytes());
        signed.map_or_else(
            |error| {
                tracing::warn!("a paper about a number was not signed: {error:#}");
                String::new()
            },
            |(signature, _)| signature,
        )
    }
}

/// The name of the connection in use, which a saved book of numbers belongs to
/// for ever, and who can sign cards for it. The Direct line that comes inside
/// the program has a name and no publisher of its own, so it signs none.
fn connection_of(in_use: InUseNow) -> Result<(String, Option<String>), &'static str> {
    Ok(match in_use {
        InUseNow::Nothing => return Err(NO_CONNECTION),
        InUseNow::BuiltIn => ("built-in".to_string(), None),
        InUseNow::Module {
            name,
            publisher_did,
        } if publisher_did.is_empty() => (name, None),
        InUseNow::Module {
            name,
            publisher_did,
        } => (format!("{publisher_did}/{name}"), Some(publisher_did)),
    })
}

mod own_changes;

impl CollaborationDirectMessageService {
    fn number_memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        let memory = self.inner.numbers.lock();
        memory.unwrap_or_else(|error| error.into_inner())
    }

    fn own_device(&self) -> String {
        self.inner.signing_key.signer_did()
    }

    /// `Ok(None)`: numbers are off.
    fn desk(&self, data: &Path) -> Result<Option<Desk>, &'static str> {
        #[cfg(unix)]
        let version = connection_module::number_book_version(data);
        let desk = self.read_desk(data);
        #[cfg(unix)]
        self.remember_book(data, version, &desk);
        desk
    }

    fn read_desk(&self, data: &Path) -> Result<Option<Desk>, &'static str> {
        let Some(keeper) = number_keeper(data).map_err(|error| {
            tracing::warn!("Elastos Numbers stay off: {error:#}");
            BAD_SWITCH
        })?
        else {
            return Ok(None);
        };
        let (connection, publisher) = connection_of(connection_module::in_use_now(data))?;
        let own = self.own_device();
        let (keeper, issuer) = match keeper {
            NumberKeeper::Home(home) if home != own => (NumberKeeper::Home(home.clone()), home),
            NumberKeeper::Home(_) | NumberKeeper::ThisHome => (NumberKeeper::ThisHome, own),
            // The key that the owner approved with the module signs its cards.
            NumberKeeper::Connection => match publisher {
                Some(publisher) if connection_module::keeps_numbers(data) => {
                    (NumberKeeper::Connection, publisher)
                }
                _ => return Err(NO_BOOK),
            },
        };
        Ok(Some(Desk {
            keeper,
            connection,
            issuer,
        }))
    }

    /// The contexts of the people of this Home whose authority still stands.
    fn people_here(&self) -> Vec<DirectContext> {
        let contexts = self.inner.contexts.lock();
        let contexts = contexts.unwrap_or_else(|error| error.into_inner());
        let contexts: Vec<_> = contexts.values().cloned().collect();
        let stands = |context: &DirectContext| self.revalidate_context(context, now_ts()).is_ok();
        contexts.into_iter().filter(stands).collect()
    }

    /// The book of this Home serves its own people and those whom they accepted.
    fn serves(&self, person: &str) -> bool {
        self.people_here().iter().any(|context| {
            context.profile.document().profile_did == person
                || context.contact_store.snapshot().is_ok_and(|known| {
                    let mut contacts = known.contacts().iter();
                    contacts.any(|contact| contact.remote_profile_did() == person)
                })
        })
    }

    fn answer_here(
        &self,
        data: &Path,
        connection: &str,
        said: &Said,
        source: &str,
    ) -> Result<Answer, Refused> {
        let (line, _) = said.read(&read_profile).ok_or(Refused::Unreadable)?;
        if !self.serves(&line.person) {
            return Err(Refused::NotAccepted);
        }
        let looks = matches!(line.ask, Ask::Find { .. });
        if looks && !self.number_memory().may_miss(&line.person, MISSES) {
            return Err(Refused::TooOften);
        }
        let kept = |error: anyhow::Error| {
            tracing::warn!("the book of numbers cannot be used: {error:#}");
            Refused::NoAnswer
        };
        let path = book_path(data, connection);
        let _one = files();
        let book = read_file::<Book>(&path).map_err(kept)?;
        let mut book = book.unwrap_or_else(|| Book::new(connection));
        if !book.is_for(connection) {
            return Err(kept(anyhow::anyhow!("it has another form")));
        }
        let random = |bytes: &mut [u8]| {
            use rand::RngCore as _;
            rand::rngs::OsRng.fill_bytes(bytes);
        };
        let key = Device(self.inner.signing_key.clone());
        let mut issuer = LocalIssuer::new(key, random);
        let changes = !looks && !matches!(line.ask, Ask::Mine { .. });
        let answer = book.answer(said, Some(source), &read_profile, &mut issuer, now_ts());
        // A card that the keeper of the key did not sign is none.
        if matches!(&answer, Ok(Answer::Card(card)) if card.signature.is_empty()) {
            return Err(Refused::NoAnswer);
        }
        match &answer {
            Err(Refused::Unknown) if looks => self.number_memory().missed(&line.person),
            Ok(_) if changes => write_file(data, &path, &book).map_err(kept)?,
            _ => {}
        }
        answer
    }

    /// A question from another Home. When this Home keeps no book, the call is
    /// refused like one that it does not know.
    pub(super) async fn receive_number_ask(
        &self,
        request: Value,
        source: String,
    ) -> Result<Value, ProviderError> {
        let unknown =
            || ProviderError::Provider("invalid direct message provider invocation".to_string());
        let service = self.clone();
        let answered = tokio::task::spawn_blocking(move || {
            let people = service.people_here();
            let data = people.first()?.contact_store.data_root().to_path_buf();
            let desk = service.desk(&data).ok().flatten()?;
            if desk.keeper != NumberKeeper::ThisHome {
                return None;
            }
            Some(match serde_json::from_value::<NumberAsk>(request) {
                Ok(asked) => service.answer_here(&data, &desk.connection, &asked.said, &source),
                Err(_) => Err(Refused::Unreadable),
            })
        });
        let answer = answered.await.ok().flatten().ok_or_else(unknown)?;
        if let Err(why) = &answer {
            tracing::debug!(%why, "a question about a number was refused");
        }
        Ok(to_wire(&answer))
    }

    async fn ask_book(
        &self,
        context: &DirectContext,
        desk: &Desk,
        ask: Ask,
        wait: Duration,
    ) -> Result<Answer, Refused> {
        let profile = serde_json::to_value(context.profile.signed_envelope())
            .map_err(|_| Refused::Unreadable)?;
        let person = &context.profile.document().profile_did;
        let key = Device(self.inner.signing_key.clone());
        let said = Said::new(&key, profile, person, &desk.connection, now_ts(), ask);
        let data = context.contact_store.data_root().to_path_buf();
        let answer = async {
            match &desk.keeper {
                NumberKeeper::ThisHome => {
                    let (service, desk) = (self.clone(), desk.clone());
                    let work = move || {
                        let source = service.own_device();
                        service.answer_here(&data, &desk.connection, &said, &source)
                    };
                    let answered = tokio::task::spawn_blocking(work).await;
                    answered.unwrap_or(Err(Refused::NoAnswer))
                }
                NumberKeeper::Home(home) => {
                    let op = NUMBER_ASK_OP.to_string();
                    let asked = NumberAsk { op, said };
                    // The question is for a Home and for nobody there. A Home that
                    // seals for people alone gets no answer then.
                    let call = self
                        .call_home(home, home.clone(), NUMBER_ASK_OP, &asked)
                        .await;
                    from_wire(&call.map_err(|_| Refused::NoAnswer)?)
                }
                NumberKeeper::Connection => {
                    let question = serde_json::to_vec(&said).map_err(|_| Refused::Unreadable)?;
                    let answer = connection_module::ask_numbers(&data, question).await;
                    let answer = answer.ok_or(Refused::NoAnswer)?;
                    from_wire(&serde_json::from_slice(&answer).map_err(|_| Refused::NoAnswer)?)
                }
            }
        };
        let answer = tokio::time::timeout(wait.min(ASK_WAIT), answer).await;
        answer.unwrap_or(Err(Refused::NoAnswer))
    }

    /// What the book says of a number, checked as far as papers can tell.
    async fn ask_whose(
        &self,
        context: &DirectContext,
        desk: &Desk,
        number: &ElastosNumber,
        wait: Duration,
    ) -> Result<Found, Refused> {
        let find = Ask::Find {
            number: number.clone(),
        };
        let answer = self.ask_book(context, desk, find, wait).await?;
        let (connection, issuer) = (&desk.connection, &desk.issuer);
        read_found(&answer, number, connection, issuer, &read_profile, now_ts())
    }

    /// Who has this number and where they are now. The book is asked each time, and
    /// without its answer nobody knows: the number may have been given back a
    /// moment ago.
    async fn look_up(
        &self,
        context: &DirectContext,
        desk: &Desk,
        number: &ElastosNumber,
        wait: Duration,
    ) -> Result<Found, Refused> {
        let found = self.ask_whose(context, desk, number, wait).await?;
        self.settle(context, desk, found, false)
    }

    /// Holds an answer against what this person knows of the number.
    fn settle(
        &self,
        context: &DirectContext,
        desk: &Desk,
        found: Found,
        decided: bool,
    ) -> Result<Found, Refused> {
        let person = &context.profile.document().profile_did;
        let data = context.contact_store.data_root();
        known::settle(data, (person, &desk.book()), found, decided).unwrap_or_else(|error| {
            tracing::warn!("what is known of a number cannot be used: {error:#}");
            Err(Refused::NoAnswer)
        })
    }

    /// [`Self::contact_behind`] for an app. It hears of no difference between a
    /// number that nobody has and one of a person who is no contact, also not by
    /// when it has to wait, and cannot use up what its person may look up.
    async fn contact_with(
        &self,
        context: &DirectContext,
        app: &str,
        desk: &Desk,
        number: &ElastosNumber,
        wait: Duration,
    ) -> Result<(Found, String), Refusal> {
        let place = format!("{} {app}", context.profile.document().profile_did);
        if !self.number_memory().may_miss(&place, APP_MISSES) {
            return Err(("busy", Refused::TooOften.words()));
        }
        let found = self.contact_behind(context, desk, number, wait).await;
        if found.as_ref().err() == Some(&NOBODY_YOU_KNOW) {
            self.number_memory().missed(&place);
        }
        found
    }

    /// The verified contact who has a number, and their device in the Profile
    /// that this Home knows.
    async fn contact_behind(
        &self,
        context: &DirectContext,
        desk: &Desk,
        number: &ElastosNumber,
        wait: Duration,
    ) -> Result<(Found, String), Refusal> {
        let found = self.look_up(context, desk, number, wait).await;
        let found = found.map_err(|why| match why {
            Refused::Unknown | Refused::GivenBack | Refused::NotAccepted => NOBODY_YOU_KNOW,
            Refused::TooOften => ("busy", why.words()),
            Refused::Changed => LEADS_ELSEWHERE,
            _ => NOT_LOOKED_UP,
        });
        let found = found?;
        // A person's own number leads to them, and they are no contact of theirs.
        if found.person == context.profile.document().profile_did {
            return Err(NOBODY_YOU_KNOW);
        }
        let device = verified_device(context, &found.person).map_err(|why| match why {
            NOT_VERIFIED => NOBODY_YOU_KNOW,
            why => why,
        })?;
        Ok((found, device))
    }

    /// The contact whom `app` names with a number in its one spelling, for a
    /// command. `Ok(None)`: numbers are off. A command reaches the device of the
    /// contact's Profile here and no other one, so that has to be where the number
    /// leads now.
    #[cfg(unix)]
    pub(super) async fn contact_by_number(
        &self,
        context: &DirectContext,
        app: &str,
        number: &str,
        wait: Duration,
    ) -> Result<Option<String>, Refusal> {
        let desk = self.desk(context.contact_store.data_root());
        let Some(desk) = desk.map_err(|_| NOT_LOOKED_UP)? else {
            return Ok(None);
        };
        let number = ElastosNumber::exact(number).map_err(|why| ("rejected", why.words()))?;
        let found = self.contact_with(context, app, &desk, &number, wait);
        let (found, device) = found.await?;
        let there = where_to(context, found, device.clone())?;
        if !there.devices.contains(&device) {
            return Err(NOT_THERE);
        }
        Ok(Some(there.person))
    }

    /// The person and the devices that `to` names: a Profile, or a number when
    /// the owner turned numbers on.
    pub(super) async fn recipient(
        &self,
        context: &DirectContext,
        app: &str,
        to: &str,
        wait: Duration,
    ) -> Result<Recipient, Refusal> {
        let named = |person: &str| {
            verified_device(context, person).map(|device| Recipient {
                person: person.to_string(),
                devices: vec![device],
            })
        };
        let Some(address) = NumberAddress::read(to) else {
            return named(to);
        };
        let desk = match self.desk(context.contact_store.data_root()) {
            Ok(Some(desk)) => desk,
            Ok(None) => return named(to),
            Err(_) => return Err(NOT_LOOKED_UP),
        };
        let address = address.map_err(|why| ("rejected", why.words()))?;
        if address.service != MESSAGING {
            return Err(OTHER_SERVICE);
        }
        let found = self.contact_with(context, app, &desk, &address.number, wait);
        let (found, device) = found.await?;
        where_to(context, found, device)
    }

    /// Every device of a person says "here" while its Home runs: when it starts,
    /// after a new Profile, and every half hour.
    pub(crate) async fn say_where_people_are(&self) {
        let service = self.clone();
        let people = tokio::task::spawn_blocking(move || {
            let mut due = Vec::new();
            for context in service.people_here() {
                let data = context.contact_store.data_root().to_path_buf();
                let Ok(Some(desk)) = service.desk(&data) else {
                    continue;
                };
                let revision = context.profile.document().revision;
                let key = own_key(&context, &desk);
                let waits = service.number_memory().own.get(&key).is_some_and(|heard| {
                    let here = heard.here.as_ref();
                    here.is_some_and(|here| {
                        here.revision == revision && here.again > Instant::now()
                    })
                });
                let card = service.own_card(&data, &desk, &key.0);
                if !waits && matches!(card, Ok(Some(_))) {
                    due.push(context.contact_store.principal_id().to_string());
                }
            }
            due
        });
        let people = people.await.unwrap_or_default();
        let say = |person: String| async move {
            if let Ok((_alone, context, desk)) = self.alone(&person).await {
                self.say_here(&context, &desk).await;
            }
        };
        futures_util::future::join_all(people.into_iter().map(say)).await;
    }

    /// `Ok(None)`: this person has no number. An error is not the same.
    fn own_card(&self, data: &Path, desk: &Desk, person: &str) -> Result<Option<Card>, Refused> {
        let mine = mine(data, person, &desk.book()).map_err(|error| {
            tracing::warn!("own numbers cannot be read: {error:#}");
            Refused::NoAnswer
        })?;
        card_of(mine.card.as_ref(), desk, person)
    }

    async fn say_here(&self, context: &DirectContext, desk: &Desk) {
        let (data, key) = (context.contact_store.data_root(), own_key(context, desk));
        let own = || self.own_card(data, desk, &key.0);
        let Ok(Some(card)) = own() else {
            return;
        };
        let mut problem = self.here_with(context, desk, &card).await.err();
        if problem.is_some_and(knows_more) {
            // Another device of this person did something with the number.
            let _ = self.look_at_own(context, desk, None).await;
            match own() {
                Ok(None) => return,
                Ok(Some(now)) if now != card => {
                    problem = self.here_with(context, desk, &now).await.err();
                }
                _ => {}
            }
        }
        if let Some(why) = problem {
            tracing::debug!(%why, "the book of numbers did not take where a person is");
        }
        let wait = match problem {
            None => HERE_AGAIN,
            Some(_) => HERE_RETRY,
        };
        let here = Here {
            revision: context.profile.document().revision,
            again: Instant::now() + wait,
            problem,
        };
        let _ = self.keep(context, desk, |_, heard| {
            heard.here = Some(here);
            Ok(())
        });
    }

    async fn here_with(
        &self,
        context: &DirectContext,
        desk: &Desk,
        card: &Card,
    ) -> Result<(), Refused> {
        let ask = Ask::Here {
            number: card.number.clone(),
            until: now_ts() + HERE_SECS,
            turn: card.turn,
        };
        let answer = self.ask_book(context, desk, ask, ASK_WAIT).await?;
        card_in(context, desk, answer, Some(&card.number)).map(drop)
    }

    /// The signed-in person and the book, for one thing after the other: nobody
    /// else asks or changes something of this person's own numbers here until what
    /// the book answered is kept. So no answer comes after a later one.
    async fn alone(
        &self,
        principal_id: &str,
    ) -> Result<(tokio::sync::OwnedMutexGuard<()>, DirectContext, Desk), &'static str> {
        let person = principal_id.to_string();
        let one = self
            .number_memory()
            .alone
            .entry(person)
            .or_default()
            .clone();
        let one = one.lock_owned().await;
        let (context, desk) = self.at_desk(principal_id)?;
        Ok((one, context, desk))
    }

    /// The one place that writes what Home keeps of a person's own numbers: their
    /// list, and what the book said, for the screen.
    fn keep(
        &self,
        context: &DirectContext,
        desk: &Desk,
        change: impl FnOnce(&mut Mine, &mut Heard) -> Result<(), Refused>,
    ) -> Result<(), Refused> {
        let (data, key) = (context.contact_store.data_root(), own_key(context, desk));
        let _one = files();
        let mut own = read_own(data).map_err(not_saved)?;
        let numbers = own.people.entry(key.0.clone()).or_default();
        let mine = numbers.entry(key.1.clone()).or_default();
        let before = mine.clone();
        // FILES serializes writers. Leave readers the last completed answer
        // while we check the card and save the new one.
        let mut heard = self
            .number_memory()
            .own
            .get(&key)
            .cloned()
            .unwrap_or_default();
        if let Err(why) = change(mine, &mut heard) {
            self.number_memory().own.entry(key).or_default().silent = heard.silent;
            return Err(why);
        }
        if mine.card != before.card {
            // Nobody said "here" with this one yet.
            heard.here = None;
        }
        #[cfg(unix)]
        {
            let card = card_of(mine.card.as_ref(), desk, &key.0);
            let home = crate::auth_state_files::home_key(data);
            heard.saved = card.ok().map(|card| (home, card.map(|c| c.number)));
        }
        let saved = if *mine != before {
            write_file(data, &own_path(data), &own).map_err(not_saved)
        } else {
            Ok(())
        };
        let mut memory = self.number_memory();
        let current = memory.own.entry(key).or_default();
        #[cfg(unix)]
        {
            // People can ask again while the file is being written.
            heard.asked = current.asked;
            if saved.is_err() {
                heard.saved = None;
            }
        }
        *current = heard;
        saved
    }

    /// Asks the book what it has of this person, because another device of theirs
    /// or somebody else may have changed it, and keeps that ([`take_over`]).
    /// `taken`: the card that the book just gave to the person.
    async fn look_at_own(
        &self,
        context: &DirectContext,
        desk: &Desk,
        taken: Option<&Card>,
    ) -> Result<(), Refused> {
        let (data, key) = (context.contact_store.data_root(), own_key(context, desk));
        let number = self.own_card(data, desk, &key.0)?.map(|card| card.number);
        let answer = self.ask_book(context, desk, Ask::Mine { number }, ASK_WAIT);
        let answer = answer.await;
        self.keep(context, desk, |mine, heard| {
            heard.silent = true;
            let Answer::Mine(book) = answer? else {
                return Err(Refused::NoAnswer);
            };
            let number = take_over(mine, desk, &key.0, taken, &book)?;
            heard.last = Some((Instant::now(), number));
            heard.offers = book.offers;
            heard.silent = false;
            Ok(())
        })
    }

    /// The signed-in person and the book, or why there is none.
    fn at_desk(&self, principal_id: &str) -> Result<(DirectContext, Desk), &'static str> {
        let context = self
            .context_for_principal(Some(principal_id))
            .ok_or(NO_PROFILE)?;
        #[cfg(all(test, unix))]
        tests::count_read(context.contact_store.data_root(), "context");
        let desk = self.desk(context.contact_store.data_root())?;
        Ok((context, desk.ok_or(SWITCHED_OFF)?))
    }

    /// Asks the book again before a person looks at their number.
    pub(crate) async fn look_again(&self, principal_id: &str) {
        if let Ok((_alone, context, desk)) = self.alone(principal_id).await {
            // The view says so when Home could not learn what the book has.
            let _ = self.look_at_own(&context, &desk, None).await;
        }
    }

    /// `data` is this Home's folder: numbers can be on before a person has a
    /// Profile.
    pub(crate) fn number_view(&self, data: &Path, principal_id: &str) -> NumberView {
        match self.desk(data) {
            Ok(None) => return NumberView::default(),
            Ok(Some(_)) => {}
            Err(why) => return NumberView::with(why),
        }
        let (context, desk) = match self.at_desk(principal_id) {
            Ok(both) => both,
            Err(why) => return NumberView::with(why),
        };
        let person = &context.profile.document().profile_did;
        let own = self.own_card(data, &desk, person);
        let known = mine(data, person, &desk.book());
        let (Ok(card), Ok(known), Ok(contacts)) = (own, known, contacts_of(&context)) else {
            return NumberView::with(say!("server.home_cannot_read_your_number_now_nothing_of"));
        };
        let memory = self.number_memory();
        let heard = memory.own.get(&own_key(&context, &desk));
        let named = |did: &str| contacts.iter().find(|(known, _)| known == did);
        let page_id = |did: &str| person_key(person, did);
        let offers = heard.into_iter().flat_map(|heard| &heard.offers);
        let offers = offers.map(|offer| Offered {
            number: offer.number.clone(),
            name: named(&offer.from).map(|(_, name)| name.clone()),
            from: Some(page_id(&offer.from)),
        });
        let problem = heard.and_then(|heard| heard.here.as_ref()?.problem);
        let missed = problem.filter(|_| card.is_some()).map(|why| {
            format!(
                "People who call your number may not find this device now. {why}",
                why = told(why)
            )
        });
        let silent = heard.is_some_and(|heard| heard.silent);
        let silence =
            silent.then(|| say!("server.whoever_keeps_the_numbers_does_not_answer_now_2").into());
        // The time of what Home knew stands behind the sentence that says so.
        let problems: Vec<String> = missed.into_iter().chain(silence).collect();
        let last = heard.and_then(|heard| heard.last.as_ref());
        let known_at = last.map(|(at, _)| now_ts().saturating_sub(at.elapsed().as_secs()));
        NumberView {
            on: true,
            stand_in: card.as_ref().is_some_and(|card| card.stand_in),
            resting: known.resting,
            keeper_id: (desk.keeper == NumberKeeper::ThisHome).then(|| self.own_device()),
            problem: (!problems.is_empty()).then(|| problems.join(" ")),
            known_at: known_at.filter(|_| silent),
            unread: false,
            offered_to: known
                .offered_to
                .filter(|_| card.is_some())
                .map(|did| Person {
                    id: page_id(&did),
                    name: named(&did).map_or_else(|| end_of(&did), |(_, name)| name.clone()),
                }),
            offers: offers.collect(),
            contacts: contacts
                .iter()
                .map(|(did, name)| Person {
                    id: page_id(did),
                    name: name.clone(),
                })
                .collect(),
            number: card.map(|card| card.number),
            switch: None,
            rests: None,
        }
    }
}

impl CollaborationDirectMessageService {
    /// Whose number it is, as far as this person may know.
    pub(crate) async fn whose_number(
        &self,
        principal_id: &str,
        typed: &str,
    ) -> Result<Whose, NotFound> {
        let number = ElastosNumber::typed(typed).map_err(told_of)?;
        let (context, desk) = self.at_desk(principal_id)?;
        let found = self.ask_whose(&context, &desk, &number, ASK_WAIT).await?;
        match self.settle(&context, &desk, found.clone(), false) {
            Ok(found) => Ok(self.told_whose(&context, &desk, found)?),
            Err(Refused::Changed) => {
                let person = &context.profile.document().profile_did;
                let data = context.contact_store.data_root();
                let known = known::all(data, person, &desk.book());
                let before = known.map_err(not_saved)?.remove(&number);
                let before_name = before.and_then(|seen| {
                    let contacts = contacts_of(&context).unwrap_or_default();
                    let mut contacts = contacts.into_iter();
                    let contact = contacts.find(|(did, _)| *did == seen.known.person);
                    contact.map(|(_, name)| name).or(seen.name)
                });
                let whose = self.told_whose(&context, &desk, found)?;
                Err(NotFound {
                    words: told(Refused::Changed),
                    changed: Some(Changed {
                        id: whose.id,
                        number,
                        before: before_name,
                        name: whose.name,
                        id_end: whose.id_end,
                    }),
                })
            }
            Err(why) => Err(why.into()),
        }
    }

    /// The person saw that a number changed and takes it for the one with this
    /// [`Changed::id`]. When it leads to a third one by now, they are asked again.
    pub(crate) async fn believe_number(
        &self,
        principal_id: &str,
        number: &ElastosNumber,
        id: &str,
    ) -> Result<Whose, NotFound> {
        let (context, desk) = self.at_desk(principal_id)?;
        let found = self.ask_whose(&context, &desk, number, ASK_WAIT).await?;
        if shown_as(&context.profile.document().profile_did, &found) != id {
            return self.whose_number(principal_id, number.digits()).await;
        }
        let found = self.settle(&context, &desk, found, true)?;
        Ok(self.told_whose(&context, &desk, found)?)
    }

    fn told_whose(
        &self,
        context: &DirectContext,
        desk: &Desk,
        found: Found,
    ) -> Result<Whose, &'static str> {
        let contacts = contacts_of(context);
        let contacts = contacts.map_err(|_| say!("server.home_cannot_read_your_contacts_now"))?;
        let named = |did: &str| {
            let mut contacts = contacts.iter();
            let contact = contacts.find(|(known, _)| known == did);
            contact.map(|(_, name)| name.clone())
        };
        let person = &context.profile.document().profile_did;
        let known = known::all(context.contact_store.data_root(), person, &desk.book());
        let known = known.map_err(not_saved).map_err(told)?;
        let mut others = known
            .into_iter()
            .filter(|(number, seen)| {
                *number != found.number
                    && number.looks_like(&found.number)
                    && seen.known.person != found.person
            })
            .map(|(number, seen)| Offered {
                name: named(&seen.known.person).or(seen.name),
                number,
                from: None,
            });
        // The person's own name for a contact wins over the one in the answer.
        let contact = named(&found.person);
        Ok(Whose {
            id: shown_as(person, &found),
            near: others.next(),
            number: found.number,
            contact: contact.is_some(),
            name: contact.or(found.name),
            id_end: end_of(&found.person),
            own: found.person == *person,
            placed: !found.devices.is_empty(),
            person: found.person,
        })
    }

    /// The person behind a typed number and where they are now, for a request to
    /// become contacts.
    /// `None`: numbers are off, or the text is no number at all.
    pub(crate) async fn person_of_number(
        &self,
        data: &Path,
        principal_id: &str,
        typed: &str,
    ) -> Option<Result<Whose, &'static str>> {
        if ElastosNumber::typed(typed) == Err(BadNumber::Letters)
            || matches!(self.desk(data), Ok(None))
        {
            return None;
        }
        let whose = self.whose_number(principal_id, typed).await;
        Some(match whose {
            Ok(whose) if !whose.own && !whose.placed => Err(told(Refused::Unsaid)),
            whose => whose.map_err(|why| why.words),
        })
    }
}

impl NumberView {
    /// Without a book Home does not know what this person has in it. Nobody has a
    /// number without a Profile.
    fn with(problem: &'static str) -> Self {
        Self {
            on: true,
            unread: problem != NO_PROFILE,
            problem: Some(problem.into()),
            ..Self::default()
        }
    }
}

/// The book knows something of this person that this device does not.
fn knows_more(why: Refused) -> bool {
    use Refused::{GivenBack, HasNumber, NotYours, Older};
    matches!(why, Older | GivenBack | NotYours | HasNumber)
}

/// The card of this person. One that ran out while Home was off counts too: it
/// is renewed by saying "here".
fn card_of(signed: Option<&Signed>, desk: &Desk, person: &str) -> Result<Option<Card>, Refused> {
    let card = signed.map(|signed| {
        Card::of(signed, &desk.connection, &desk.issuer)
            .filter(|card| card.person == person)
            .ok_or(Refused::NoAnswer)
    });
    card.transpose()
}

/// The card in an answer of the book, when it is a good one for this person and
/// for `number`.
fn card_in(
    context: &DirectContext,
    desk: &Desk,
    answer: Answer,
    number: Option<&ElastosNumber>,
) -> Result<(Signed, Card), Refused> {
    let Answer::Card(signed) = answer else {
        return Err(Refused::NoAnswer);
    };
    let card = read_card(&signed, &desk.connection, &desk.issuer, now_ts())
        .filter(|card| card.person == context.profile.document().profile_did)
        .filter(|card| number.is_none_or(|number| card.number == *number))
        .ok_or(Refused::NoAnswer)?;
    Ok((signed, card))
}

/// The devices that a message goes to. Without a word of the person nobody knows
/// where they are: `device`, of the contact's Profile here, can be one that they
/// left. That Profile is never replaced by an older one.
fn where_to(context: &DirectContext, found: Found, device: String) -> Result<Recipient, Refusal> {
    if found.devices.is_empty() {
        return Err(NOT_LOOKED_UP);
    }
    let known = context.contact_store.accepted_profile(&found.person);
    let known = known.ok().flatten().map(|it| {
        let document = it.document();
        (
            it.identity_step() as u64,
            document.updated_at,
            document.revision,
        )
    });
    // A key that this Home does not have for the contact yet leads nobody to a
    // new device: that key is confirmed first, as for a message by their ID.
    let newer = known.is_some_and(|known| found.order.0 == known.0 && found.order >= known);
    Ok(Recipient {
        person: found.person,
        devices: if newer { found.devices } else { vec![device] },
    })
}

fn own_key(context: &DirectContext, desk: &Desk) -> Key {
    (context.profile.document().profile_did.clone(), desk.book())
}

/// Takes over what the book has of this person, and says which number that has in
/// use for them. Where the two differ, the later turn is right. A book that knows
/// less than the person takes nothing from them. Of two numbers the one that the
/// book has in use is right, unless this device knows that it was given back later.
/// `taken`: the book just gave them this one because they asked for it. It counts
/// at a lower turn than this device knows too: a book that was put back gives a
/// number again at the turn that it knows.
fn take_over(
    mine: &mut Mine,
    desk: &Desk,
    person: &str,
    taken: Option<&Card>,
    book: &elastos_number::Mine,
) -> Result<Option<ElastosNumber>, Refused> {
    let had = card_of(mine.card.as_ref(), desk, person)?;
    let card = card_of(book.card.as_ref(), desk, person)?;
    let number = card.as_ref().map(|card| card.number.clone());
    // Somebody else took it, and only by this person's own word.
    let passed_on = had.as_ref().zip(book.passed.as_ref());
    let passed_on = passed_on.is_some_and(|(had, word)| {
        let word = word.passes(&had.number, &desk.connection, &read_profile);
        word.is_some_and(|(from, to, said)| {
            from == person && to != person && still_offered(said, had.turn)
        })
    });
    if passed_on {
        mine.card = None;
    }
    for (number, turn) in &book.resting {
        let in_use = had.as_ref().filter(|had| had.number == *number);
        if in_use.is_none_or(|had| had.turn <= *turn) {
            mine.rest(number.clone(), mine.turn(number).max(*turn));
            if in_use.is_some() {
                mine.card = None;
            }
        }
    }
    if let Some(card) = card {
        // Turns count the changes of one number. Two do not compare.
        let (same, other) = match had {
            Some(had) if had.number == card.number => (Some(had), None),
            had => (None, had),
        };
        let is_taken = |it: &Card| it.number == card.number && it.turn <= card.turn;
        let known = match same {
            Some(had) => had.turn,
            None if taken.is_some_and(is_taken) => 0,
            None => mine.turn(&card.number),
        };
        if card.turn >= known {
            // One that the book does not have for them cannot be taken again.
            let theirs = |it: &Card| book.resting.iter().any(|(rests, _)| *rests == it.number);
            if let Some(other) = other.filter(|it| mine.card.is_some() && theirs(it)) {
                mine.rest(other.number, other.turn);
            }
            mine.rests_no_more(&card.number);
            mine.card = book.card.clone();
            mine.offered_to = book.offered_to.clone();
        }
    }
    if mine.card.is_none() {
        mine.offered_to = None;
    }
    Ok(number)
}

fn not_saved(error: anyhow::Error) -> Refused {
    tracing::warn!("own numbers cannot be kept: {error:#}");
    Refused::NoAnswer
}

/// The ID and the name of each contact.
fn contacts_of(context: &DirectContext) -> anyhow::Result<Vec<(String, String)>> {
    let known = context.contact_store.snapshot()?;
    let both = |contact: &crate::collaboration_contact_store::CollaborationAcceptedContact| {
        let name = contact.remote_display_name().to_string();
        (contact.remote_profile_did().to_string(), name)
    };
    Ok(known.contacts().iter().map(both).collect())
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
