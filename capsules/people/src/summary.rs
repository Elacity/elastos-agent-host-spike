//! What Home answers. A field that Home leaves out is empty here, and one that
//! this app does not know is left aside.

use serde::Deserialize;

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
    /// Contact requests that wait for an answer in Inbox.
    pub requests: usize,
    /// Community shows this person to everybody there.
    pub in_community: bool,
    pub contacts: Contacts,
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

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Contact {
    pub id: String,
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

impl Contact {
    /// One short status. A request that cannot be delivered says so. Only a
    /// sign of life of a connected contact says something: without one they may
    /// be offline or may not show themselves in Community, and Home cannot tell
    /// which. A relationship this app does not know is a state it cannot
    /// describe, so it says that.
    pub fn status(&self) -> String {
        match self.relationship.as_str() {
            "connected" => match self.reachable {
                Some(true) => "Online now".into(),
                Some(false) | None => String::new(),
            },
            "requested" if self.undelivered => "Not delivered".into(),
            "requested" => "Request sent".into(),
            "conversation" => "In conversation".into(),
            "declined" => "Declined".into(),
            "removed" => "Removed".into(),
            "removed_you" => "No longer connected".into(),
            "" => "Unknown state".into(),
            other => format!("Unknown state ({other})"),
        }
    }

    /// A request sent by ID, before this Home holds their signed Profile, has no
    /// name to show. Its status stands in the name's place.
    pub fn title(&self) -> String {
        match self.name.trim() {
            "" => self.status(),
            name => name.into(),
        }
    }
}

impl Visible {
    pub fn addable(&self) -> bool {
        self.status == "visible"
    }

    pub fn relationship(&self) -> &'static str {
        match self.status.as_str() {
            "contact" => "Contact",
            "requested" => "Request sent",
            "pending" => "Wants to add you",
            _ => "",
        }
    }
}

/// The part of an id that names it on a button: 24 of its hex digits.
pub fn key(id: &str) -> &str {
    let hex = id.rsplit(':').next().unwrap_or_default();
    hex.get(..24).unwrap_or(hex)
}
