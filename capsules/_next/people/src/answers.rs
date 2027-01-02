//! What Home answers. A field that Home leaves out is empty here, and one that
//! this app does not know is left aside.

use serde::Deserialize;
use serde_json::{json, Value};

use crate::words::{clean, theirs};

/// A part of the contacts, and what else is new about people.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Contacts {
    /// Names the whole list. Another name: something in it changed.
    pub at: String,
    pub total: usize,
    /// How many match what was looked for. `contacts` is a part of these.
    pub found: usize,
    pub contacts: Vec<Contact>,
    /// How many wait for an answer in Inbox, and who they are.
    pub requests: usize,
    pub asking: Vec<Asking>,
    pub blocked: usize,
    /// How many are contacts. The others wait for an answer, or it is over.
    pub connected: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Contact {
    /// Home's name for them, and the ID that they can give to others.
    pub id: String,
    pub public_id: String,
    pub name: String,
    pub handle: Option<String>,
    /// What is between the two: `connected`, `requested` and so on.
    pub status: String,
    pub online: Option<bool>,
    /// Why a request waits longer than usual.
    pub note: Option<String>,
    pub can_message: bool,
    pub conversation: Option<String>,
    /// Since when it is so, in milliseconds since 1970.
    pub at: u64,
}

/// Somebody who asks to be a contact. The answer is given in Inbox.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Asking {
    pub id: String,
    pub name: String,
    pub handle: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Nearby {
    pub at: String,
    pub total: usize,
    pub found: usize,
    pub nearby: Vec<Visible>,
}

/// Somebody who is public now.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Visible {
    pub id: String,
    pub name: String,
    pub handle: Option<String>,
    /// `visible` when there is nothing between the two yet.
    pub status: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Me {
    /// `ready`, `new`, or anything else: it cannot be read.
    pub state: String,
    pub id: String,
    pub name: String,
    /// A name to start with, from the sign-up.
    pub suggested: String,
    pub public: Public,
    /// Not there: a number means nothing on this Home.
    pub number: Option<Number>,
}

/// The person's own Elastos Number.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Number {
    /// False: Home does not know now whether they have one.
    pub known: bool,
    pub own: Option<String>,
}

impl Me {
    pub fn own_number(&self) -> Option<&str> {
        self.number.as_ref()?.own.as_deref()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Public {
    /// Whether it can be turned on here at all.
    pub can: bool,
    pub on: bool,
    pub status: String,
    pub message: String,
    /// Community shows this person to everybody there.
    pub in_community: bool,
    /// False: this Home has no way to other people's Homes.
    pub reachable: Option<bool>,
}

/// What a change answers.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Done {
    pub status: String,
    pub message: String,
    /// Home's name for the person behind a number.
    pub person: String,
}

impl Public {
    /// Whether anybody can be added here at all.
    pub fn configured(&self) -> bool {
        self.reachable != Some(false)
    }
}

impl Contact {
    /// One short status. A request that cannot be delivered says so. Only a sign
    /// of life of a contact says something: without one they may be offline or
    /// may not show themselves in Community, and Home cannot tell which. A
    /// relationship this app does not know is a state it cannot describe, so it
    /// says that.
    pub fn says(&self) -> String {
        match self.status.as_str() {
            "connected" => match self.online {
                Some(true) => say!("people.online_now").into(),
                Some(false) | None => String::new(),
            },
            "requested" if self.note.is_some() => say!("people.not_delivered").into(),
            "requested" => say!("people.request_sent").into(),
            "on_hold" => say!("people.new_key_confirm_it").into(),
            "conversation" => say!("people.in_conversation").into(),
            "declined" => say!("people.declined").into(),
            "removed" => say!("people.removed").into(),
            "removed_you" => say!("people.no_longer_connected").into(),
            "blocked" => say!("people.blocked").into(),
            "" => say!("people.unknown_state").into(),
            other => format!(say!("people.unknown_state_other"), other = other),
        }
    }

    /// A request sent by ID, before this Home holds their signed Profile, has no
    /// name to show. Its status stands in the name's place.
    pub fn title(&self) -> String {
        match self.name.trim() {
            "" => clean(&self.says()),
            name => theirs(name),
        }
    }

    pub fn named(&self) -> bool {
        !self.name.trim().is_empty()
    }

    pub fn is_contact(&self) -> bool {
        self.status == "connected"
    }

    /// A contact who shows a new key that nobody here has confirmed.
    pub fn is_on_hold(&self) -> bool {
        self.status == "on_hold"
    }

    pub fn can_be_removed(&self) -> bool {
        self.is_contact() || self.is_on_hold()
    }

    pub fn is_blocked(&self) -> bool {
        self.status == "blocked"
    }

    /// What ended can begin again, with a new request.
    pub fn can_be_asked_again(&self) -> bool {
        matches!(self.status.as_str(), "declined" | "removed" | "removed_you")
    }

    /// What Chat starts with to write to them.
    pub fn chat(&self) -> Option<Value> {
        let conversation = self.conversation.as_ref().filter(|_| self.can_message)?;
        Some(json!({ "conversation_id": conversation }))
    }
}

impl Visible {
    pub fn can_be_added(&self) -> bool {
        self.status == "visible"
    }

    pub fn says(&self) -> &'static str {
        match self.status.as_str() {
            "contact" => say!("people.contact"),
            "requested" => say!("people.request_sent"),
            "pending" => say!("people.wants_to_add_you"),
            _ => "",
        }
    }
}
