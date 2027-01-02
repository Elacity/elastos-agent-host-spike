//! What Home answers, as this app reads it. Every field may be missing, and one
//! that this app does not know is left aside, so an older or a newer Home is
//! read as far as it goes.

use serde::Deserialize;
use serde_json::Value;

macro_rules! answers {
    ($($(#[$doc:meta])+ $name:ident { $($(#[$rule:meta])* $field:ident: $kind:ty),* $(,)? })*) => { $(
        $(#[$doc])+
        #[derive(Clone, Debug, Default, PartialEq, Deserialize)]
        #[serde(default)]
        pub struct $name { $($(#[$rule])* pub $field: $kind),* }
    )* };
}

answers! {
    /// Space on the computer that runs this Home.
    Disk { total: u64, available: u64, usable: u64, level: String }
    /// Everything about this Home that fits one look.
    Home {
        storage: Option<Disk>,
        you: You, kit: Kit, passphrase: String, device: Device, source: Source,
        update: Update, guests: Guests, community: Option<Community>,
        presence: Option<Presence>, appearance: Appearance, background: Background,
        /// The owner lets Home open after a restart without the passphrase.
        opens_by_itself: bool,
        /// What the lock of this open Home does not cover yet, in Home's words.
        not_covered: String,
        /// Whether this person can have agents here. Missing: Home did not say.
        agents: Option<bool>,
        /// Missing when only somebody else may see it, or Home could not read it.
        connection: Option<Connection>,
    }
    /// The person. Counts are missing when Home could not read the passkeys.
    You {
        name: String, role: String, passkeys: Option<u64>, accounts: Option<u64>,
        people: Vec<Account>,
    }
    /// Somebody who can sign in to this Home. `used` is in seconds since 1970.
    Account { name: String, me: bool, admin: bool, passkeys: u64, used: u64 }
    /// How far the Recovery Kit is, in one word. `lost`: the Profile did not come
    /// back from it. `keyed`: there is a kit that opens the files.
    Kit {
        state: String, lost: bool, attention: Attention, records: Option<Records>,
        left: Option<Left>, keyed: bool,
    }
    /// What a kit lacks for somebody who publishes: `missing`, `unknown`, `gone`
    /// or `unread`.
    Records { what: String, many: u64 }
    /// Kits that are still on the computer that runs Home, and how many of them
    /// have no password.
    Left { kits: u64, open: u64 }
    /// How this Home reaches others: `built_in`, `module` or `none`, or `passkey`
    /// when only a sign-in with one shows it. A release without People says `unavailable`.
    Connection {
        now: String, module: Option<Module>, next: Option<Module>, restart: bool,
        problem: String, several: bool, unsupported: String,
    }
    /// A module and the first signs of its maker's name.
    Module { name: String, maker: String, version: String, bundle_suffix: String }
    /// What else needs the person before their files and wallet are safe.
    Attention { unfinished: bool, unencrypted: bool, wallet_unread: bool, files: u64 }
    /// This computer.
    Device { id: String, version: String, installed: String, start_with_computer: Option<bool>, numbers: bool, number_section: String }
    /// Where updates come from.
    Source { configured: bool, channel: String, development: bool, checks: bool }
    /// The update that waits or runs.
    Update {
        configured: bool, available: bool,
        /// Whether Home can start it now. An older Home does not say.
        can_start: Option<bool>,
        /// Another release than the one whose update ended last.
        is_other: bool,
        version: String, publisher: String,
        changes: Vec<String>, message: String, start_needed: String, running: bool,
        phase: String, said: String, to: String, done: Option<u64>, of: Option<u64>,
        checks: Option<Checks>,
    }
    /// Whether Home looks for updates by itself.
    Checks { on: bool, label: String, message: String }
    /// Whether new people can make a guest account.
    Guests { on: bool, can_change: bool }
    /// Whether this Home is in Community.
    Community { configured: bool, joined: bool, detail: String }
    /// Whether the person is shown there. An empty mode is no choice yet.
    Presence { configured: bool, joined: bool, mode: String }
    /// How Home looks.
    Appearance {
        theme: String, accent: String, accent_custom: String, dock_auto_hide: bool,
        sounds: bool,
    }
    /// The picture behind the desktop.
    Background {
        picture: bool, contrast: bool, strength: u8,
        /// The name under which Home's page shows it.
        name: Option<String>,
    }

    /// The ways Home can be shown.
    Views { active: String, views: Vec<View> }
    /// One of them.
    View { id: String, name: String, about: String, can_open: bool }

    /// The models of this person.
    Models {
        here: Option<Vec<Here>>, hosted: Option<Vec<Hosted>>, unfinished: Option<u64>,
        shared: Option<Vec<Shared>>, shared_unread: bool, can_change: bool, web: Option<Web>,
    }
    /// A model that runs on this computer.
    Here {
        id: String, cid: String, name: String, size: Option<u64>, state: String,
        done: Option<u64>,
        of: Option<u64>,
        /// Home's word for what keeps it from being used.
        why: Option<String>,
        /// Whether the computer has memory for it: `fits`, `insufficient` or
        /// `unavailable`.
        memory: String,
        /// It waits until there is room on the disk.
        waits: bool,
        kept: bool,
    }
    /// A model that somebody else runs.
    Hosted { id: String, name: String, by: String, model: String, state: String, answers: bool }
    /// A model that contacts may use.
    Shared { id: String, name: String, people: u64, can_stop: bool }
    /// Which addresses apps and hosted models may reach.
    Web { on: bool, every_host: bool, hosts: Vec<String> }

    /// The agents of this person.
    Agents {
        state: String, agents: Vec<Agent>, apps: Option<Vec<String>>, stopping: bool,
        unknown: Vec<UnknownStep>,
    }
    /// One agent. `on` is missing when Home did not say. `plan` says how far it
    /// is with what it was allowed, and `goes_on` that this is going to change.
    Agent {
        id: String, name: String, on: Option<bool>, running: bool, stopping: bool, plan: String,
        goes_on: bool,
    }
    /// A step of an agent whose end Home does not know.
    UnknownStep { step: String, end: String }

    /// The chains that Home knows.
    Chains { chains: Vec<Chain> }
    /// One of them.
    Chain { id: String, name: String, symbol: String, tells: bool }
    /// How it is now.
    ChainState { id: String, online: bool, block: Option<u64>, place: Option<String>, can_control: bool }

    /// A part of the list of apps and services.
    Parts { total: u32, from: u32, parts: Vec<Part> }
    /// One of them.
    Part { id: String, name: String, state: String, service: bool }
    /// Everything about one.
    PartDetail {
        id: String, name: String, service: bool, state: String,
        #[serde(rename = "type")] kind: String,
        role: String, version: String, maker: String, needs: Vec<String>, allows: Vec<Allows>,
        keeps: Vec<String>, checked: Option<bool>, checked_by: String, content: String,
        signature: String, operations: Vec<String>,
    }
    /// A name and what may be done with it.
    Allows { name: String, actions: Vec<String> }
    /// What an operation would need.
    Plan { allows: Vec<Allows>, log: Vec<String> }

    /// What the person shares and what their contacts could share.
    Sharing {
        mine: Vec<Mine>, people: Vec<Person>, page: usize, pages: usize, total: Option<usize>,
        set_up_here: Vec<String>,
    }
    /// Something of this Home.
    Mine { offer_id: String, kind: String, name: Option<String>, shared: bool, terms: Option<Terms> }
    /// What to accept before a hosted model is shared.
    Terms { ack: String, text: String }
    /// One contact.
    Person { name: String, offers: Vec<Theirs> }
    /// Something of theirs.
    Theirs { offer_id: String, kind: String, state: String, models: Vec<Model> }
    /// A model that a contact names.
    Model { id: String, title: String, revision: String }

    /// How this Home stands beside its speed and memory limits.
    Speed { rows: Vec<SpeedRow>, has_programs: bool }
    /// One of the four limits.
    SpeedRow {
        limit: String, title: String, unit: String, value: Option<f64>, most: f64, state: String,
    }
}

impl Source {
    /// Whether this is one of the channels of the official project.
    pub fn is_known(&self) -> bool {
        matches!(self.channel.as_str(), "stable" | "canary" | "jetson-test")
    }
}

impl Home {
    pub fn admin(&self) -> bool {
        self.you.role == "admin"
    }
}

/// Why there is no answer. `code` is Home's word for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct No {
    pub code: String,
    pub said: String,
}

impl No {
    pub fn new(code: &str, said: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            said: said.into(),
        }
    }

    pub fn odd() -> Self {
        Self::new("odd", "Home gave an answer that System cannot read.")
    }
}

pub type Answer = Result<Value, No>;

/// The answer of one of Home's own names: `{status, data}` or `{status, code,
/// message}`.
pub fn answer(bytes: &[u8]) -> Answer {
    let mut answer: Value = serde_json::from_slice(bytes).map_err(|_| No::odd())?;
    match answer["status"].as_str() {
        Some("ok") => Ok(answer["data"].take()),
        Some("error") => {
            let said = answer["message"].as_str().unwrap_or("Home said no.");
            Err(No::new(answer["code"].as_str().unwrap_or("failed"), said))
        }
        _ => Err(No::odd()),
    }
}

pub fn read<T: serde::de::DeserializeOwned>(answer: Answer) -> Result<T, No> {
    serde_json::from_value(answer?).map_err(|_| No::odd())
}
