//! What each control does, and what an answer of Home changes. No calls are
//! made here: an event gives the calls to make, and each comes back with its
//! answer.
//!
//! Passkeys, the Recovery Kit, the passphrase, updates, keys for hosted models
//! and starting an agent are Home's own. For these the app leads to Home's own
//! page, with `settings.open`, and shows what came of it.

use std::collections::{BTreeMap, BTreeSet};

use elastos_capsule_os::v3::words::{
    Happening, Row, RowsPart, Value as Given, WindowWidth, MAX_PART_ROWS,
};
use serde_json::{json, Value};

use crate::data::{
    self, Answer, Background, ChainState, Chains, Checks, Home, No, Part, PartDetail, Parts,
    Person, Plan, Theirs, Views,
};
use crate::view;

mod answers;
mod look;
mod pull;

#[cfg(test)]
pub use pull::{colour_of, tint_of};

/// Contacts and parts come from Home this many at a time.
pub const PAGE: u32 = 100;
/// A contact's Home answers in its own time. The person sees the list as soon
/// as it is there, and can look again later.
const MODEL_LOOKS: u8 = 8;
/// How long the app waits before it looks again at something that goes on, and
/// at a Home where nothing seems to happen, in milliseconds.
const SOON: u64 = 3_000;
const NOW_AND_THEN: u64 = 30_000;
/// Between two places of something that a person pulls. Home takes 240 calls a
/// minute, and whoever pulls for a while needs some for the rest.
const PULL_REST: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Accounts,
    Appearance,
    View,
    Sharing,
    Backup,
    Security,
    Models,
    Agents,
    Updates,
    Storage,
    Device,
    Details,
}

use Section::*;

impl Section {
    pub const ALL: [Self; 12] = [
        Accounts, Appearance, View, Sharing, Backup, Security, Models, Agents, Updates, Storage,
        Device, Details,
    ];

    /// The name it has in a start value. The first seven are also the names
    /// that Home, Inbox and Wallet use since 2.0.
    pub fn key(self) -> &'static str {
        match self {
            Accounts => "account",
            Appearance => "personalization",
            View => "shell",
            Security => "security",
            Models => "models",
            Agents => "agents",
            Storage => "storage",
            Device => "about",
            Sharing => "sharing",
            Backup => "backup",
            Updates => "updates",
            Details => "details",
        }
    }

    pub fn named(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|section| section.key() == key)
    }

    /// The button that leads to what Home does itself for this section.
    pub fn careful_step(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Accounts => ("open.passkeys", "Passkeys and accounts"),
            Backup | Security => ("open.recovery", "Open Recovery Kit"),
            Storage => ("open.storage", "Manage storage"),
            Models => ("open.models", "Manage models"),
            Agents => ("open.agents", "Manage agents"),
            Updates => ("open.update", "Open updates"),
            Device => ("open.connection", "Choose the connection"),
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Accounts => "Accounts",
            Appearance => "Appearance",
            View => "Home view",
            Sharing => "Sharing",
            Backup => "Recovery and backup",
            Security => "Security",
            Models => "Models",
            Agents => "Agents",
            Updates => "Updates",
            Storage => "Storage",
            Device => "About this Home",
            Details => "Technical details",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Accounts => "person",
            Appearance => "sun",
            View => "home",
            Sharing => "share",
            Backup => "restore",
            Security => "shield",
            Models => "grid",
            Agents => "people",
            Updates => "download",
            Storage => "folder",
            Device => "info",
            Details => "code",
        }
    }

    /// What people type when they look for it.
    fn words(self) -> &'static str {
        match self {
            Accounts => "passkey credential signin sign in wallet admin guest person name konten konto gast",
            Appearance => "theme light dark accent colour color background wallpaper picture dock sound contrast language erscheinungsbild design hell dunkel akzentfarbe farben hintergrund bild klänge kontrast sprache wählen",
            View => "shell desktop terminal home gui cli home-ansicht neuer desktop",
            Sharing => "services offers contacts browser exit engine model ask stop teilen kontakte angebote dienste",
            Backup => "recovery kit restore import download files copy lost wiederherstellung und sicherung wiederherstellungskit dateien",
            Security => "guest access passphrase lock keys restart server community presence hidden sicherheit zugriff",
            Models => "ai hosted provider openrouter venice key web access allowed hosts prompt local shared modelle ki verwalten",
            Agents => "agent create allow start stop agenten erstellen verwalten",
            Updates => "version channel stable test release publisher changes download",
            Storage => "disk free space trash files speicher papierkorb",
            Device => "about identity id connection module blockchain bitcoin elastos chain node help log restart computer speed memory über dieses home verbindung gerät hilfe speicher tempo",
            Details => "inspect permissions verification component capsule approval operation technische details komponenten prüfung freigabe",
        }
    }

    /// Whether each word of the search is one of these: the name, what people
    /// type, and `more`, which is what Home said of this section.
    pub fn fits(self, find: &str, more: &str) -> bool {
        let find = find.trim().to_lowercase();
        let more = more.to_lowercase();
        let all = format!("{} {} {more}", self.name().to_lowercase(), self.words());
        find.split_whitespace().all(|word| all.contains(word))
    }
}

/// Something that Home was asked for: what it said last, and whether it is
/// being asked now.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept<T> {
    pub is: Option<T>,
    pub wrong: Option<No>,
    pub busy: bool,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            is: None,
            wrong: None,
            busy: false,
        }
    }
}

impl<T: serde::de::DeserializeOwned> Kept<T> {
    /// What was there stays when Home gives no answer; the person is told.
    fn take(&mut self, answer: Answer) {
        self.busy = false;
        match data::read(answer) {
            Ok(is) => (self.is, self.wrong) = (Some(is), None),
            Err(no) => self.wrong = Some(no),
        }
    }
}

/// A question before something that is not easily undone. It names what it is
/// about, so that a yes never goes to what stands in that place by then.
#[derive(Clone, Debug, PartialEq)]
pub enum Question {
    Share(String),
    StopMine(String),
    Remove(String),
    StopModel(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub section: Section,
    pub text: String,
    pub good: bool,
}

/// What a contact's page shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contacts {
    /// Pages of the list, as they came.
    pub pages: BTreeMap<u32, Vec<Person>>,
    pub total: u32,
    pub version: u64,
    /// The contact that is open, found again by one of their offers.
    pub open: Option<String>,
    /// How many looks are left for the models of this contact.
    looks: u8,
    /// Home told of a change while a look was on its way. That look may have
    /// the answer of before, so another one follows it.
    again: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartList {
    pub find: String,
    pub pages: BTreeMap<u32, Vec<Part>>,
    pub total: u32,
    pub version: u64,
    pub open: Option<String>,
    pub detail: Kept<PartDetail>,
    pub operation: Option<String>,
    pub plan: Kept<Plan>,
    /// The request is in Inbox.
    pub asked: bool,
}

/// How one chain was when it was asked last.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChainNow {
    pub busy: bool,
    /// What the person told it to do, as long as that goes on.
    pub doing: Option<String>,
    pub state: Option<ChainState>,
    /// Why it did not do that.
    pub wrong: String,
}

/// How an agent ended when the person stopped it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stopped {
    /// It has not ended yet.
    pub stopping: bool,
    /// Its steps whose end Home does not know.
    pub unknown: Vec<String>,
}

/// What a person sets by pulling. Each place on the way counts, and the last
/// one is the one that stays.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pull {
    Dark,
    Colour,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewAgent {
    pub name: String,
    pub app: String,
    /// The name, the app and the request that Home was asked for last. The same
    /// request is sent again until Home took it, so that a lost answer never
    /// makes two agents. Another name or app is another request.
    asked: Option<[String; 3]>,
}

/// Rows that Home wants and that this app has to fetch first.
#[derive(Clone, Debug, PartialEq)]
struct Wish {
    list: &'static str,
    version: u64,
    first: u32,
    many: u32,
}

/// One call to Home, and what its answer is for.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub call: Call,
    pub then: Then,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    /// `localhost://system/home`, `look` or `change`.
    System { change: bool, params: Value },
    /// `localhost://services/offers`, `list` or `change`.
    Sharing { change: bool, params: Value },
    /// Home's service `settings`.
    Settings {
        operation: &'static str,
        params: Value,
    },
    /// Reads a picture that the person chose and brings it to Home in parts.
    Picture {
        grant: String,
        kind: String,
        size: u64,
    },
    /// Opens another app. It needs the press of the person.
    OpenApp { app: &'static str, start: Value },
    /// Rows that Home asked for.
    Rows(RowsPart),
    /// Waits a moment before the next step.
    Wait(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Home,
    /// A look at one of the lists.
    Views,
    Models,
    Agents,
    Chains,
    Chain(String),
    Speed,
    /// The person changed something of it. The answer has the whole list.
    ViewSet,
    SharingStopped,
    AgentSet(String),
    AgentStopped(String),
    ChainSet(String),
    Parts(u32, u64),
    Part(String),
    Plan(String, String),
    Asked(String, String),
    Sharing(u32, u64),
    RefreshContact(u64),
    /// Something of this section changed. The words are for the person when it
    /// worked.
    Saved(Section, String),
    Channel(String),
    Background(&'static str),
    Community,
    Presence,
    Checks,
    /// An agent with this name and this app.
    AgentMade(String, String),
    /// The change of an offer, and whether the contact's models come next.
    Offer {
        done: String,
        models: bool,
        /// What of this Home is shared from now on, or no longer.
        mine: Option<(String, bool)>,
    },
    /// Home's own page is open.
    Opened,
    Nothing,
}

impl Then {
    /// The section where a person who made this change waits for its answer.
    /// They may look at another one by then.
    fn place(&self) -> Option<Section> {
        Some(match self {
            Self::ViewSet => View,
            Self::SharingStopped => Models,
            Self::AgentSet(_) | Self::AgentStopped(_) | Self::AgentMade(..) => Agents,
            Self::ChainSet(_) => Device,
            Self::Asked(..) => Details,
            Self::Offer { .. } => Sharing,
            Self::Saved(section, _) => *section,
            Self::Background(_) => Appearance,
            Self::Community | Self::Presence => Security,
            Self::Channel(_) | Self::Checks => Updates,
            _ => return None,
        })
    }
}

pub struct System {
    pub section: Section,
    /// The main pane is in front on a phone.
    pub open: bool,
    pub find: String,
    pub home: Kept<Home>,
    /// How Home was before a change that is under way. It comes back when Home
    /// says no, so nothing is shown that is not so.
    before: Option<Home>,
    pub views: Kept<Views>,
    /// Only a current answer can mark a view or rule one out.
    /// Both buttons stay in place while System asks Home again.
    pub view_known: bool,
    pub models: Kept<data::Models>,
    pub agents: Kept<data::Agents>,
    pub chains: Kept<Chains>,
    pub chain: BTreeMap<String, ChainNow>,
    pub speed: Kept<data::Speed>,
    pub sharing: Kept<data::Sharing>,
    pub contacts: Contacts,
    /// Home changes what is shared. A look at the list is no reason to refuse a
    /// press or a yes, but this is.
    offering: bool,
    pub parts: PartList,
    pub new_agent: NewAgent,
    pub question: Option<Question>,
    pub said: Option<Said>,
    /// What came of a change after the person had gone to another section. It is
    /// said where they made it, when they come back.
    later: BTreeMap<Section, Said>,
    /// The section that an answer belongs to.
    place: Option<Section>,
    /// What was asked of an agent last, and what can be tried again as it was.
    agent_step: Option<Step>,
    pub agent_again: Option<Step>,
    /// The agent that is asked to do something, and what.
    pub agent_busy: Option<(String, &'static str)>,
    pub stopped: BTreeMap<String, Stopped>,
    /// Agents that the person went to start on Home's own page.
    started: BTreeSet<String>,
    /// What the person pulls: the place that is on its way to Home, and whether
    /// they went on since.
    pull: Option<Pull>,
    pulled_on: bool,
    pull_sent: Option<Home>,
    /// What the person did while another change was on its way, the last one of
    /// each control.
    waits: Vec<Happening>,
    /// The control of the last change that did not have to wait.
    changed: Option<String>,
    /// The three sliders of a colour. Grey has no hue of its own, so it is kept.
    tint: Option<(String, [i64; 3])>,
    /// What is wrong with the colour that the person typed, and what they typed.
    pub colour_problem: String,
    pub colour_typed: String,
    /// A picture is on its way to Home.
    pub picture_busy: bool,
    /// Each press has its own call in Program. Only the last answer can mark a view.
    pub view_changes: usize,
    /// A later look can confirm the last press even if its answer was lost.
    view_wanted: Option<&'static str>,
    /// Somebody can see the window.
    shown: bool,
    width: Option<WindowWidth>,
    wishes: Vec<Wish>,
    /// Part of the names of requests, so that no two are the same.
    seed: String,
    requests: u32,
}

fn same_view(id: &str, listed: &str) -> bool {
    id == listed || id == "home-desk" && listed == "home-gui"
}

fn step(call: Call, then: Then) -> Step {
    Step { call, then }
}

fn look(params: Value, then: Then) -> Step {
    let change = false;
    step(Call::System { change, params }, then)
}

fn change(params: Value, then: Then) -> Step {
    let change = true;
    step(Call::System { change, params }, then)
}

fn settings(operation: &'static str, params: Value, then: Then) -> Step {
    step(Call::Settings { operation, params }, then)
}

/// The control of a setting that a person used, if it was one.
fn control(what: &Happening) -> Option<&str> {
    let (Happening::Toggled(id, _)
    | Happening::Chosen(id, _)
    | Happening::Slid(id, _)
    | Happening::Typed(id, _)
    | Happening::Pressed(id)
    | Happening::FilesChosen(id, _)) = what
    else {
        return None;
    };
    let settings = [
        "theme",
        "accent",
        "accent.custom",
        "tint.turn",
        "tint.strong",
        "tint.bright",
        "dock",
        "sounds",
        "contrast",
        "strength",
        "picture",
        "picture.reset",
        "guests",
        "community",
        "presence",
        "checks",
        "channel",
    ];
    settings.contains(&id.as_str()).then_some(id.as_str())
}

/// The app rests before the next call.
fn pause(milliseconds: u64) -> Step {
    step(Call::Wait(milliseconds), Then::Nothing)
}

/// Home's own page for one of the careful steps.
fn page_of_home(page: &str) -> Vec<Step> {
    vec![settings("open", json!({"page": page}), Then::Opened)]
}

/// Home's own page at this agent, so that nobody looks for it a second time.
fn page_of_agent(id: &str, task: bool) -> Vec<Step> {
    let mut params = json!({"page": "agents", "agent": id});
    if task {
        params["task"] = json!(true);
    }
    vec![settings("open", params, Then::Opened)]
}

/// `#4f7fff`, however it was typed.
fn colour(text: &str) -> Option<String> {
    let digits = text.trim().trim_start_matches('#').to_lowercase();
    let good = digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    good.then(|| format!("#{digits}"))
}

impl System {
    /// `seed` is different in each run of the app.
    pub fn new(seed: impl Into<String>) -> Self {
        Self {
            section: Accounts,
            open: false,
            find: String::new(),
            home: Kept::default(),
            before: None,
            views: Kept::default(),
            view_known: false,
            models: Kept::default(),
            agents: Kept::default(),
            chains: Kept::default(),
            chain: BTreeMap::new(),
            speed: Kept::default(),
            sharing: Kept::default(),
            contacts: Contacts::default(),
            offering: false,
            parts: PartList::default(),
            new_agent: NewAgent::default(),
            question: None,
            said: None,
            later: BTreeMap::new(),
            place: None,
            agent_step: None,
            agent_again: None,
            agent_busy: None,
            stopped: BTreeMap::new(),
            started: BTreeSet::new(),
            pull: None,
            pulled_on: false,
            pull_sent: None,
            waits: Vec::new(),
            changed: None,
            tint: None,
            colour_problem: String::new(),
            colour_typed: String::new(),
            picture_busy: false,
            view_changes: 0,
            view_wanted: None,
            shown: true,
            width: None,
            wishes: Vec::new(),
            seed: seed.into(),
            requests: 0,
        }
    }

    /// Something that is different in each run of the app.
    pub fn set_seed(&mut self, seed: String) {
        self.seed = seed;
    }

    /// The first thing the app asks.
    pub fn start(&mut self) -> Vec<Step> {
        self.home.busy = true;
        vec![look(json!({"home": null}), Then::Home)]
    }

    /// Home names the section that a person chose elsewhere, for example the
    /// update in Inbox. A name that is not known leaves the app where it is.
    pub fn opened_with(&mut self, start: &[u8]) -> Vec<Step> {
        let start: Value = serde_json::from_slice(start).unwrap_or_default();
        let named = start["settings"].as_str().and_then(Section::named);
        let section = match (named, start["focus"].as_str(), start["view"].as_str()) {
            (Some(Device), Some("update"), _) => Some(Updates),
            (named @ Some(_), ..) => named,
            // Sharing was an app of its own and was opened with one of these.
            (None, _, Some("mine" | "people")) => Some(Sharing),
            _ => None,
        };
        match section {
            Some(section) => self.go(section),
            None => Vec::new(),
        }
    }

    fn say(&mut self, text: impl Into<String>, good: bool) {
        let (section, text) = (self.place.unwrap_or(self.section), text.into());
        let said = (!text.is_empty()).then_some(Said {
            section,
            text,
            good,
        });
        match said {
            Some(said) if section != self.section => {
                self.later.insert(section, said);
            }
            said if section == self.section => self.said = said,
            _ => {}
        }
    }

    fn no(&mut self, no: &No) {
        self.say(no.said.clone(), false);
    }

    /// Shows a section and asks for what it shows.
    pub fn go(&mut self, section: Section) -> Vec<Step> {
        self.section = section;
        self.open = true;
        self.question = None;
        self.said = self.later.remove(&section);
        self.contacts.open = None;
        self.parts.open = None;
        self.look_again()
    }

    fn look_home(&mut self) -> Step {
        self.home.busy = true;
        look(json!({"home": null}), Then::Home)
    }

    fn look_views(&mut self) -> Step {
        self.views.busy = true;
        look(json!({"views": null}), Then::Views)
    }

    fn look_models(&mut self) -> Step {
        self.models.busy = true;
        look(json!({"models": null}), Then::Models)
    }

    fn look_agents(&mut self) -> Step {
        self.agents.busy = true;
        look(json!({"agents": null}), Then::Agents)
    }

    /// Asks Home again for what the section in front shows.
    pub fn look_again(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        match self.section {
            View => {
                self.view_known = false;
                steps.push(self.look_views());
            }
            Models => steps.push(self.look_models()),
            Agents => steps.push(self.look_agents()),
            Sharing => return vec![self.ask_contacts(0, true)],
            Details => return vec![self.ask_parts(0, true)],
            Device => {
                self.chains.busy = true;
                steps.push(look(json!({"chains": null}), Then::Chains));
                if self.home.is.as_ref().is_none_or(Home::admin) {
                    self.speed.busy = true;
                    steps.push(look(json!({"speed": null}), Then::Speed));
                }
            }
            _ => {}
        }
        steps.insert(0, self.look_home());
        steps
    }

    fn ask_contacts(&mut self, page: u32, anew: bool) -> Step {
        self.sharing.busy = true;
        if anew {
            self.contacts.again = false;
            self.contacts.version += 1;
            if self.contacts.open.is_none() {
                self.contacts.pages.clear();
            }
            self.wishes.retain(|wish| wish.list != "people");
        }
        let person = self.contacts.open.as_deref().filter(|_| anew);
        let params = json!({"page": page, "max": PAGE, "person": person});
        let change = false;
        // Keep the selected contact on screen until its new page arrives.
        let then = match person {
            Some(_) => Then::RefreshContact(self.contacts.version),
            None => Then::Sharing(page, self.contacts.version),
        };
        step(Call::Sharing { change, params }, then)
    }

    fn ask_parts(&mut self, page: u32, anew: bool) -> Step {
        if anew {
            self.parts.version += 1;
            self.parts.pages.clear();
            self.wishes.retain(|wish| wish.list != "parts");
            self.parts.detail = Kept::default();
        }
        let params = json!({"parts": {"from": page * PAGE, "max": PAGE, "find": self.parts.find}});
        look(params, Then::Parts(page, self.parts.version))
    }

    /// The contact that is open.
    pub fn person(&self) -> Option<&Person> {
        let offer = self.contacts.open.as_ref()?;
        let named = |theirs: &Theirs| theirs.offer_id == *offer;
        let all = self.contacts.pages.values().flatten();
        all.into_iter()
            .find(|person| person.offers.iter().any(named))
    }

    /// One setting changes at a time. A person who is quicker than Home has not
    /// pressed for nothing: what they did is done next.
    fn has_to_wait(&self, what: &Happening) -> bool {
        let pulls = match control(what) {
            None => return false,
            Some("strength") => Some(Pull::Dark),
            Some(id) if id.starts_with("tint.") || id == "accent.custom" => Some(Pull::Colour),
            Some(_) => None,
        };
        !(self.can_set() || pulls.is_some() && self.pull == pulls)
    }

    /// What a person did or Home tells, as the calls to make now.
    pub fn happened(&mut self, what: &Happening) -> Vec<Step> {
        if self.has_to_wait(what) {
            let same = |other: &Happening| control(other) == control(what);
            self.waits.retain(|other| !same(other));
            self.waits.push(what.clone());
            return Vec::new();
        }
        if let Some(control) = control(what) {
            self.changed = Some(control.into());
        }
        match what {
            Happening::RowsChosen(list, keys) if list == "sections" => {
                let section = keys.first().and_then(|key| Section::named(key));
                section.map_or_else(Vec::new, |section| self.go(section))
            }
            Happening::RowOpened(list, key) => self.row_opened(list, key),
            Happening::Typed(field, text) => self.typed(field, text),
            Happening::Toggled(toggle, on) => self.toggled(toggle, *on),
            Happening::Chosen(choice, keys) => match keys.first() {
                Some(key) => self.chosen(choice, key),
                None => Vec::new(),
            },
            Happening::Slid(slider, value) => self.slid(slider, *value),
            Happening::Pressed(button) => self.pressed(button),
            Happening::Confirmed(_) => self.confirmed(),
            Happening::Left(id) => {
                match id.as_str() {
                    "main" => self.open = false,
                    _ => self.question = None,
                }
                Vec::new()
            }
            Happening::FormSent(form, values) if form == "new-agent" => {
                for sent in values {
                    match (sent.id.as_str(), &sent.value) {
                        ("agent.name", Given::Text(name)) => {
                            self.new_agent.name.clone_from(name);
                        }
                        ("agent.app", Given::Chosen(apps)) => {
                            self.new_agent.app = apps.first().cloned().unwrap_or_default();
                        }
                        // Home did not say which apps there are.
                        ("agent.app", Given::Text(app)) => {
                            self.new_agent.app = app.trim().into();
                        }
                        _ => {}
                    }
                }
                self.make_agent()
            }
            Happening::FilesChosen(button, files) if button == "picture" => match files.first() {
                Some(file) if self.can_set() => {
                    self.picture_busy = true;
                    self.said = None;
                    let call = Call::Picture {
                        grant: file.grant.clone(),
                        kind: file.media_type.clone(),
                        size: file.size,
                    };
                    let done = "Your picture is behind the desktop now.";
                    vec![step(call, Then::Background(done))]
                }
                _ => Vec::new(),
            },
            Happening::FilesRefused(_, why) => {
                self.say(why.clone(), false);
                Vec::new()
            }
            Happening::ServiceChanged(_) => self.changed_elsewhere(),
            Happening::WindowHidden => {
                self.shown = false;
                Vec::new()
            }
            // What changed while nobody looked is read when somebody does. A
            // page of Home that was loaded again says the same width once more.
            Happening::WindowShown(width) => {
                let before = self.width.replace(*width);
                let back = !std::mem::replace(&mut self.shown, true);
                let mut looks = match back || before == Some(*width) {
                    true => self.changed_elsewhere(),
                    false => Vec::new(),
                };
                // A desktop that Terminal gave way to says no farewell, and can
                // come back in another width. Nor does a setting that is being
                // saved keep this look away.
                if self.section == View && (back || before.is_some()) {
                    self.view_known = false;
                    if looks.is_empty() {
                        looks.push(self.look_views());
                    }
                }
                looks
            }
            _ => Vec::new(),
        }
    }

    /// The rows of a list from `first` on, as far as they are here, and what to
    /// ask Home for the rest. Those go to the screen when they come.
    pub fn rows(&mut self, list: &str, first: u32, many: u32) -> (Vec<Row>, Vec<Step>) {
        let many = many.min(MAX_PART_ROWS as u32);
        let (list, version, total) = match list {
            "people" => ("people", self.contacts.version, self.contacts.total),
            "parts" => ("parts", self.parts.version, self.parts.total),
            _ => return (view::rows(self, list, first, many), Vec::new()),
        };
        let (mut at, end) = (first, total.min(first.saturating_add(many)));
        let (mut rows, mut steps, mut gap) = (Vec::new(), Vec::new(), false);
        while at < end {
            let page = at / PAGE;
            let many = end.min((page + 1) * PAGE) - at;
            let wish = Wish {
                list,
                version,
                first: at,
                many,
            };
            if !self.has_page(list, page) {
                gap = true;
                let of_page = |wish: &Wish| wish.list == list && wish.first / PAGE == page;
                let is_asked = self.wishes.iter().any(of_page);
                self.wishes.push(wish);
                if !is_asked {
                    steps.push(match list {
                        "people" => self.ask_contacts(page, false),
                        _ => self.ask_parts(page, false),
                    });
                }
            } else if gap {
                steps.extend(self.give(&wish));
            } else {
                rows.extend(view::rows(self, list, at, many));
            }
            at += many;
        }
        (rows, steps)
    }

    fn has_page(&self, list: &str, page: u32) -> bool {
        match list {
            "people" => self.contacts.pages.contains_key(&page),
            _ => self.parts.pages.contains_key(&page),
        }
    }

    fn give(&self, wish: &Wish) -> Option<Step> {
        let rows = view::rows(self, wish.list, wish.first, wish.many);
        let part = RowsPart {
            id: wish.list.into(),
            version: wish.version,
            first: wish.first,
            rows,
        };
        (!part.rows.is_empty()).then(|| step(Call::Rows(part), Then::Nothing))
    }

    /// The rows of a page that the person waited for.
    fn wished(&mut self, list: &str, page: u32) -> Vec<Step> {
        let of_page = |wish: &Wish| wish.list == list && wish.first / PAGE == page;
        let all = std::mem::take(&mut self.wishes);
        let (wishes, rest) = all.into_iter().partition::<Vec<_>, _>(of_page);
        self.wishes = rest;
        wishes.iter().filter_map(|wish| self.give(wish)).collect()
    }

    fn row_opened(&mut self, list: &str, key: &str) -> Vec<Step> {
        match list {
            "sections" => Section::named(key).map_or_else(Vec::new, |section| self.go(section)),
            "people" => {
                self.said = None;
                self.contacts.open = Some(key.into());
                Vec::new()
            }
            "parts" => {
                self.said = None;
                self.parts.open = Some(key.into());
                self.parts.detail = Kept::default();
                self.parts.detail.busy = true;
                self.parts.operation = None;
                self.parts.plan = Kept::default();
                self.parts.asked = false;
                let params = json!({"part": {"id": key}});
                vec![look(params, Then::Part(key.into()))]
            }
            _ => Vec::new(),
        }
    }

    /// `<list>.<what to do>.<tag of the key>`: a button on one card of a list.
    fn card_pressed(&mut self, button: &str) -> Option<Vec<Step>> {
        let (list, rest) = button.split_once('.')?;
        let (what, tag) = rest.split_once('.')?;
        let key = self.key_of(list, tag)?;
        Some(self.act(list, &key, what))
    }

    /// The key that this tag stands for, if it is still in the list.
    fn key_of(&self, list: &str, tag: &str) -> Option<String> {
        let models = self.models.is.as_ref();
        let of = |keys: Vec<&String>| {
            let found = keys.into_iter().find(|key| crate::page::tag(key) == tag);
            found.cloned()
        };
        match list {
            "here" => of(models?.here.iter().flatten().map(|it| &it.id).collect()),
            "hosted" => of(models?.hosted.iter().flatten().map(|it| &it.id).collect()),
            "shared" => of(models?.shared.iter().flatten().map(|it| &it.id).collect()),
            "agents" => {
                let agents = self.agents.is.as_ref()?;
                of(agents.agents.iter().map(|it| &it.id).collect())
            }
            "chains" => {
                let chains = self.chains.is.as_ref()?;
                of(chains.chains.iter().map(|it| &it.id).collect())
            }
            _ => None,
        }
    }

    fn act(&mut self, list: &str, key: &str, what: &str) -> Vec<Step> {
        self.said = None;
        match (list, what) {
            ("here" | "hosted", "use") => {
                let mut start = json!({"offer_id": key});
                // A model of this Home is named by what it is made of as well.
                let here = self
                    .models
                    .is
                    .iter()
                    .flat_map(|all| all.here.iter().flatten());
                let mut here = here.filter(|_| list == "here");
                if let Some(model) = here.find(|model| model.id == key) {
                    start["model_cid"] = json!(model.cid);
                }
                vec![step(
                    Call::OpenApp {
                        app: "assistant",
                        start,
                    },
                    Then::Opened,
                )]
            }
            ("shared", "stop") => {
                self.question = Some(Question::StopModel(key.into()));
                Vec::new()
            }
            ("agents", "on" | "off") => {
                let on = what == "on";
                let doing = if on {
                    "Turning on…"
                } else {
                    "Turning off…"
                };
                let params = json!({"agent": {"id": key, "on": on}});
                self.agent(key, doing, change(params, Then::AgentSet(key.into())))
            }
            // Its task is written there too, and is saved before it starts.
            ("agents", "start") => {
                self.stopped.remove(key);
                self.started.insert(key.into());
                page_of_agent(key, false)
            }
            ("agents", "open") => page_of_agent(key, true),
            ("agents", "stop") => {
                self.started.remove(key);
                let params = json!({"stop_agent": {"id": key}});
                self.agent(
                    key,
                    "Stopping…",
                    change(params, Then::AgentStopped(key.into())),
                )
            }
            ("chains", "ask") => self.ask_chain(key).into_iter().collect(),
            ("chains", "start" | "stop" | "restart") => {
                let now = self.chain.entry(key.into()).or_default();
                // A look that is on its way is no reason to refuse the press.
                if now.doing.is_some() {
                    return Vec::new();
                }
                now.busy = true;
                now.wrong.clear();
                now.doing = Some(what.into());
                let params = json!({"chain": {"id": key, "action": what}});
                vec![change(params, Then::ChainSet(key.into()))]
            }
            _ => Vec::new(),
        }
    }

    /// One thing at a time is asked of an agent, and it can be asked again as
    /// it was when nobody knows what came of it.
    fn agent(&mut self, key: &str, doing: &'static str, step: Step) -> Vec<Step> {
        if self.agent_busy.is_some() {
            return Vec::new();
        }
        self.agent_busy = Some((key.into(), doing));
        self.agent_again = None;
        self.agent_step = Some(step.clone());
        self.said = None;
        vec![step]
    }

    fn ask_chain(&mut self, id: &str) -> Option<Step> {
        let known = self.chains.is.as_ref()?.chains.iter();
        let tells = known.into_iter().any(|chain| chain.id == id && chain.tells);
        tells.then(|| {
            self.chain.entry(id.into()).or_default().busy = true;
            look(json!({"chain": {"id": id}}), Then::Chain(id.into()))
        })
    }

    fn typed(&mut self, field: &str, text: &str) -> Vec<Step> {
        match field {
            "find" => self.search(text),
            "parts.find" => {
                if self.parts.find == text {
                    return Vec::new();
                }
                self.parts.find = text.into();
                vec![self.ask_parts(0, true)]
            }
            "accent.custom" => match colour(text) {
                Some(colour) => {
                    self.colour_problem.clear();
                    let same = |home: &Home| home.appearance.accent_custom == colour;
                    if self.home.is.as_ref().is_some_and(same) {
                        return Vec::new();
                    }
                    self.pulled(Pull::Colour, |now| now.appearance.accent_custom = colour)
                }
                None => {
                    self.colour_typed = text.into();
                    self.colour_problem = "Write a colour as # and six digits or letters from a \
                        to f, such as #4f7fff."
                        .into();
                    Vec::new()
                }
            },
            "agent.name" => {
                self.new_agent.name = text.into();
                Vec::new()
            }
            "agent.app" => {
                self.new_agent.app = text.into();
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn make_agent(&mut self) -> Vec<Step> {
        let apps = self
            .agents
            .is
            .as_ref()
            .and_then(|agents| agents.apps.as_ref());
        let only = apps.and_then(|apps| apps.first().cloned());
        if self.new_agent.app.is_empty() {
            self.new_agent.app = only.unwrap_or_default();
        }
        if self.new_agent.name.trim().is_empty() {
            self.say("Give the agent a name.", false);
            return Vec::new();
        }
        if self.new_agent.app.is_empty() {
            self.say("Name the app for this agent.", false);
            return Vec::new();
        }
        let new = &mut self.new_agent;
        let (name, app) = (new.name.trim().to_string(), new.app.clone());
        let asked = new.asked.take();
        let same = |asked: &[String; 3]| asked[0] == name && asked[1] == app;
        let asked = asked.filter(same).unwrap_or_else(|| {
            self.requests += 1;
            let request = format!("{}-{}", self.seed, self.requests);
            [name.clone(), app.clone(), request]
        });
        let params = json!({"new_agent": {"name": name, "app": app, "request": asked[2]}});
        new.asked = Some(asked);
        self.agent("", "Creating…", change(params, Then::AgentMade(name, app)))
    }

    pub fn can_set(&self) -> bool {
        self.before.is_none() && !self.picture_busy
    }

    /// Shows a change at once and remembers how it was.
    fn set(&mut self, with: impl FnOnce(&mut Home)) -> bool {
        if !self.can_set() {
            return false;
        }
        self.said = None;
        let Some(home) = &mut self.home.is else {
            return false;
        };
        self.before = Some(home.clone());
        with(home);
        true
    }

    fn appearance(&mut self, params: Value, with: impl FnOnce(&mut data::Appearance)) -> Vec<Step> {
        match self.set(|home| with(&mut home.appearance)) {
            true => {
                let then = Then::Saved(Appearance, String::new());
                vec![settings("appearance", params, then)]
            }
            false => Vec::new(),
        }
    }

    fn toggled(&mut self, toggle: &str, on: bool) -> Vec<Step> {
        if let Some(at) = toggle.strip_prefix("mine.") {
            let at = at.parse::<usize>().ok();
            return at.map_or_else(Vec::new, |at| self.mine_toggled(at, on));
        }
        match toggle {
            "dock" => self.appearance(json!({"dock_auto_hide": on}), |now| now.dock_auto_hide = on),
            "sounds" => self.appearance(json!({"sounds": on}), |now| now.sounds = on),
            "contrast" => match self.set(|home| home.background.contrast = on) {
                true => {
                    let now = self.home.is.as_ref().map(|home| home.background.clone());
                    vec![self.dark_step(&now.unwrap_or_default())]
                }
                false => Vec::new(),
            },
            "guests" => match self.set(|home| home.guests.on = on) {
                true => {
                    let done = if on {
                        "Guest creation on."
                    } else {
                        "Guest creation off."
                    };
                    vec![settings(
                        "guests",
                        json!({"on": on}),
                        Then::Saved(Security, done.into()),
                    )]
                }
                false => Vec::new(),
            },
            "checks" => {
                let set = self.set(|home| {
                    if let Some(checks) = &mut home.update.checks {
                        checks.on = on;
                    }
                });
                match set {
                    true => vec![change(json!({"checks": {"on": on}}), Then::Checks)],
                    false => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// Sharing starts with the terms, where there are some, and ends with a
    /// question. What shares nothing that costs goes at once.
    fn mine_toggled(&mut self, at: usize, on: bool) -> Vec<Step> {
        let mine = self
            .sharing
            .is
            .as_ref()
            .and_then(|sharing| sharing.mine.get(at));
        let Some(mine) = mine else {
            return Vec::new();
        };
        self.said = None;
        let (id, asks) = (mine.offer_id.clone(), mine.terms.is_some());
        match (on, asks) {
            (true, false) => return self.offer_mine(&id, true),
            (true, true) => self.question = Some(Question::Share(id)),
            (false, _) => self.question = Some(Question::StopMine(id)),
        }
        Vec::new()
    }

    /// Something of this Home, by the name that Home has for it.
    pub fn mine_named(&self, id: &str) -> Option<&data::Mine> {
        let mut mine = self.sharing.is.iter().flat_map(|sharing| &sharing.mine);
        mine.find(|mine| mine.offer_id == id)
    }

    fn offer_mine(&mut self, id: &str, on: bool) -> Vec<Step> {
        let Some(mine) = self.mine_named(id) else {
            return Vec::new();
        };
        let mut params = json!({"offer_id": mine.offer_id, "section": "mine", "selected": on});
        if let Some(terms) = mine.terms.as_ref().filter(|_| on) {
            params["terms_ack"] = json!(terms.ack);
        }
        let name = view::mine_name(mine);
        let done = match on {
            true => format!("Your contacts can now ask for: {name}."),
            false => format!("No longer shared: {name}."),
        };
        self.offer(params, done, false)
    }

    fn offer(&mut self, params: Value, done: String, models: bool) -> Vec<Step> {
        if self.offering {
            return Vec::new();
        }
        (self.sharing.busy, self.offering) = (true, true);
        self.said = None;
        let change = true;
        let mine = match (&params["section"], &params["offer_id"], &params["selected"]) {
            (Value::String(section), Value::String(id), Value::Bool(on)) if section == "mine" => {
                Some((id.clone(), *on))
            }
            _ => None,
        };
        vec![step(
            Call::Sharing { change, params },
            Then::Offer { done, models, mine },
        )]
    }

    fn chosen(&mut self, choice: &str, key: &str) -> Vec<Step> {
        match choice {
            "theme" => self.appearance(json!({"theme": key}), |now| now.theme = key.into()),
            "accent" => self.appearance(json!({"accent": key}), |now| now.accent = key.into()),
            "presence" => {
                let set = self.set(|home| {
                    if let Some(presence) = &mut home.presence {
                        presence.mode = key.into();
                    }
                });
                match set {
                    true => vec![change(json!({"presence": {"mode": key}}), Then::Presence)],
                    false => Vec::new(),
                }
            }
            "channel" => {
                let same = |home: &Home| home.source.channel == key;
                if self.home.is.as_ref().is_none_or(same) {
                    return Vec::new();
                }
                if !self.set(|home| home.source.channel = key.into()) {
                    return Vec::new();
                }
                let done = match key {
                    "stable" => {
                        "Stable selected. Home keeps its installed version. The next stable \
                         release newer than it will be offered."
                    }
                    _ => "Test versions selected. Home receives test versions and stable releases.",
                };
                let params = json!({"channel": key});
                vec![settings("channel", params, Then::Channel(done.into()))]
            }
            "agent.app" => {
                self.new_agent.app = key.into();
                Vec::new()
            }
            "operation" => {
                let Some(part) = self.parts.open.clone() else {
                    return Vec::new();
                };
                self.parts.operation = Some(key.into());
                self.parts.asked = false;
                self.parts.plan = Kept::default();
                self.parts.plan.busy = true;
                let params = json!({"plan": {"id": part, "operation": key}});
                vec![look(params, Then::Plan(part, key.into()))]
            }
            _ => Vec::new(),
        }
    }

    fn change_view(&mut self, id: &'static str) -> Vec<Step> {
        if self.view_closed(id) {
            self.view_wanted = None;
            self.say("Home cannot show this view now.", false);
            return Vec::new();
        }
        self.view_wanted = Some(id);
        self.view_known = false;
        self.view_changes += 1;
        self.said = None;
        vec![change(json!({"view": {"id": id}}), Then::ViewSet)]
    }

    fn pressed(&mut self, button: &str) -> Vec<Step> {
        if let Some(page) = button.strip_prefix("open.") {
            self.said = None;
            // The kit is opened by two buttons, to save it and to bring one.
            return page_of_home(page.split('.').next().unwrap_or(page));
        }
        if let Some(at) = button.strip_prefix("theirs.") {
            return self.theirs(at);
        }
        if let Some(at) = button.strip_prefix("model.") {
            return self.ask_for_model(at.parse().ok());
        }
        if let Some(steps) = self.card_pressed(button) {
            return steps;
        }
        match button {
            "view.home-desk" => self.change_view("home-desk"),
            "view.home-cli" => self.change_view("home-cli"),
            "agents.retry" => match self.agent_again.take() {
                Some(step) => {
                    let key = match &step.then {
                        Then::AgentSet(key) | Then::AgentStopped(key) => key.clone(),
                        _ => String::new(),
                    };
                    self.agent(&key, "Trying again…", step)
                }
                None => Vec::new(),
            },
            "part.again" => match self.parts.open.clone() {
                Some(part) => self.row_opened("parts", &part),
                None => Vec::new(),
            },
            "plan.again" => match self.parts.operation.clone() {
                Some(operation) => self.chosen("operation", &operation),
                None => Vec::new(),
            },
            again if again == "again" || again.ends_with(".again") => {
                self.said = None;
                self.look_again()
            }
            "library" => {
                let (app, start) = ("library", json!({}));
                vec![step(Call::OpenApp { app, start }, Then::Opened)]
            }
            "picture.reset" if self.can_set() => {
                self.said = None;
                self.picture_busy = true;
                let done = "The picture of ElastOS is back.";
                vec![change(json!({"no_picture": null}), Then::Background(done))]
            }
            "community" => {
                let joined = self
                    .home
                    .is
                    .as_ref()
                    .and_then(|home| home.community.as_ref());
                let Some(joined) = joined.map(|community| community.joined) else {
                    return Vec::new();
                };
                if !self.set(|_| {}) {
                    return Vec::new();
                }
                let params = json!({"community": {"joined": !joined}});
                vec![change(params, Then::Community)]
            }
            "people.back" => {
                self.contacts.open = None;
                self.contacts.looks = 0;
                self.said = None;
                Vec::new()
            }
            "parts.back" => {
                self.parts.open = None;
                self.said = None;
                Vec::new()
            }
            "approval" => {
                let part = &mut self.parts;
                let (Some(id), Some(operation), Some(_)) =
                    (&part.open, &part.operation, &part.plan.is)
                else {
                    return Vec::new();
                };
                let params = json!({"ask_approval": {"id": id, "operation": operation}});
                let then = Then::Asked(id.clone(), operation.clone());
                part.plan.busy = true;
                vec![change(params, then)]
            }
            _ => Vec::new(),
        }
    }

    /// `ask.<n>`, `models.<n>` or `remove.<n>` of the open contact.
    fn theirs(&mut self, button: &str) -> Vec<Step> {
        let Some((word, at)) = button.split_once('.') else {
            return Vec::new();
        };
        let Some(person) = self.person() else {
            return Vec::new();
        };
        let theirs = at
            .parse::<usize>()
            .ok()
            .and_then(|at| person.offers.get(at));
        let Some(theirs) = theirs else {
            return Vec::new();
        };
        let (who, offer) = (view::name_of(person), theirs.offer_id.clone());
        match word {
            "ask" => {
                let params = json!({"offer_id": offer, "section": "others", "selected": true});
                let done = format!("You asked {who}. The answer shows up here.");
                self.offer(params, done, false)
            }
            "models" => {
                let params = json!({"offer_id": offer, "section": "catalog", "selected": true});
                self.contacts.looks = MODEL_LOOKS;
                self.offer(params, String::new(), true)
            }
            "remove" => {
                self.question = Some(Question::Remove(offer));
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn ask_for_model(&mut self, at: Option<usize>) -> Vec<Step> {
        let Some(person) = self.person() else {
            return Vec::new();
        };
        let theirs = person
            .offers
            .iter()
            .find(|theirs| theirs.kind == "remote_model");
        let model = theirs
            .zip(at)
            .and_then(|(theirs, at)| theirs.models.get(at));
        let Some((theirs, model)) = theirs.zip(model) else {
            return Vec::new();
        };
        let params = json!({"offer_id": theirs.offer_id, "section": "others", "selected": true,
            "model_offer_id": model.id, "model_offer_revision": model.revision});
        let done = format!(
            "You asked {}. The answer shows up here.",
            view::name_of(person)
        );
        self.offer(params, done, false)
    }

    /// The yes to the question in front.
    fn confirmed(&mut self) -> Vec<Step> {
        match self.question.take() {
            Some(Question::Share(id)) => self.offer_mine(&id, true),
            Some(Question::StopMine(id)) => self.offer_mine(&id, false),
            Some(Question::Remove(offer)) => {
                let params = json!({"offer_id": offer, "section": "others", "selected": false});
                self.offer(params, "Removed.".into(), false)
            }
            Some(Question::StopModel(id)) => {
                self.models.busy = true;
                let params = json!({"stop_sharing": {"id": id}});
                vec![change(params, Then::SharingStopped)]
            }
            None => Vec::new(),
        }
    }
}
