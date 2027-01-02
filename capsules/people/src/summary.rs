//! What Home answers. A field that Home leaves out is empty here, and one that
//! this app does not know is left aside.

use serde::Deserialize;

/// A text of somebody's own choosing, between two marks. Home says the sentences
/// of this app in the person's language, leaves what is marked as it is, and
/// takes the marks away.
pub fn theirs(text: &str) -> String {
    format!("\u{2068}{text}\u{2069}")
}

/// One answer of Home: what was asked for, or why not, in words for a person.
#[derive(Deserialize)]
pub struct Answer<T> {
    pub status: String,
    pub data: Option<T>,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
}

/// What a change answers.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Done {
    pub message: String,
    /// Of an ID: a request to this person may go out.
    pub new: bool,
    /// Of a number: Home's name for the person behind it.
    pub person: String,
}

/// The whole picture, or only `seen` when Home waited and nothing changed.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Summary {
    /// Names this answer. Home waits while its own picture has the same name.
    pub seen: String,
    /// The part of a name that `contacts.rows` was asked for.
    pub find: String,
    pub profile: Option<Profile>,
    /// The person's own public ID, or empty before they have a Profile.
    pub id: String,
    /// The owner turned Elastos Numbers on, so a number is a way to add somebody.
    pub numbers: bool,
    /// The person's own number, or empty.
    pub number: String,
    /// Home does not know now whether they have one.
    pub number_unknown: bool,
    /// Contact requests that wait for an answer in Inbox.
    pub requests: usize,
    /// Community shows this person to everybody there.
    pub in_community: bool,
    pub contacts: Contacts,
    pub blocked: Blocked,
    pub public: Public,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Profile {
    /// `ready`, `setup`, or anything else: it cannot be read.
    pub state: String,
    pub name: String,
    /// A name to start with, from the sign-up.
    pub suggested: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Contacts {
    /// All of them, and those that match `find`. `rows` can hold fewer.
    pub all: usize,
    /// Those who are contacts. The others wait for an answer, or it is over.
    pub connected: usize,
    pub found: usize,
    pub undelivered: bool,
    pub rows: Vec<Contact>,
}

/// How many people are blocked, and whether `contacts` holds them this time.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Blocked {
    pub all: usize,
    pub shown: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Contact {
    pub id: String,
    pub public_id: String,
    pub name: String,
    pub relationship: String,
    pub reachable: Option<bool>,
    pub undelivered: bool,
    pub can_message: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Public {
    pub configured: bool,
    pub enabled: bool,
    pub status: String,
    pub message: String,
    pub all: usize,
    pub rows: Vec<Visible>,
}

/// Somebody who is public now.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Visible {
    pub id: String,
    pub name: String,
    /// `visible` when there is no relationship with them yet.
    pub status: String,
}

impl Summary {
    /// What Home was asked for: a part of a name, and whether among the blocked.
    pub fn asked(&self) -> (String, bool) {
        (self.find.clone(), self.blocked.shown)
    }
}

impl Contact {
    /// One short status. A request that cannot be delivered says so. Only a
    /// sign of life of a connected contact says something: without one they may
    /// be offline or may not show themselves in Community, and Home cannot tell
    /// which. A relationship this app does not know is a state it cannot
    /// describe, so it says that.
    pub fn status(&self) -> String {
        match self.relationship.as_str() {
            "connected" => match self.reachable {
                Some(true) => say!("people.online_now").into(),
                Some(false) | None => String::new(),
            },
            "requested" if self.undelivered => say!("people.not_delivered").into(),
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
            "" => self.status(),
            name => theirs(name),
        }
    }
}

impl Visible {
    pub fn addable(&self) -> bool {
        self.status == "visible"
    }

    pub fn relationship(&self) -> &'static str {
        match self.status.as_str() {
            "contact" => say!("people.contact"),
            "requested" => say!("people.request_sent"),
            "pending" => say!("people.wants_to_add_you"),
            _ => "",
        }
    }
}

/// The part of an id that names it on a button: 24 of its hex digits.
pub fn key(id: &str) -> &str {
    let hex = id.rsplit(':').next().unwrap_or_default();
    hex.get(..24).unwrap_or(hex)
}
