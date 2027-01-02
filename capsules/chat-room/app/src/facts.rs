//! What Home answers, as this app reads it. Fields that it does not know are
//! left out, so Home can say more later.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

/// The conversation that all members of Community share. On a Home without
/// Community it is the room of that Home.
pub const SHARED: &str = "community";

/// Home says `null` for what it does not know. That is the same as nothing.
fn or_nothing<'de, T, D>(from: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

/// How long a list is, and a mark for each of its blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Parts {
    pub total: u32,
    pub in_block: u32,
    pub blocks: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct AccessMark {
    pub waiting: u32,
    pub mark: String,
}

/// The picture of now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct News {
    pub seen: String,
    pub community: bool,
    pub me: Option<String>,
    /// The language of the person: `en` or `de`.
    #[serde(default, deserialize_with = "or_nothing")]
    pub language: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub find: String,
    /// How many conversations have something new. `None` when Home cannot say.
    pub unread: Option<u32>,
    pub state: Way,
    pub detail: Option<String>,
    pub notice: Option<String>,
    /// Why the shared conversation is not open to this person.
    pub closed: Option<String>,
    pub presence: Option<String>,
    /// Home could not read the conversations with contacts: `chats` lacks them.
    #[serde(default, deserialize_with = "or_nothing")]
    pub chats_failed: bool,
    /// There is no way from this Home to other people.
    #[serde(default, deserialize_with = "or_nothing")]
    pub alone: bool,
    pub quiet: Option<Quiet>,
    #[serde(default, deserialize_with = "or_nothing")]
    pub gone: Vec<String>,
    /// Open conversations that Home could not read now.
    #[serde(default, deserialize_with = "or_nothing")]
    pub unreadable: Vec<String>,
    /// Whose conversations are open, also when the list shows others. `None`
    /// for one that Home has no name for.
    #[serde(default, deserialize_with = "or_nothing")]
    pub open: BTreeMap<String, Option<Chat>>,
    pub chats: Parts,
    pub people: Parts,
    #[serde(default, deserialize_with = "or_nothing")]
    pub messages: BTreeMap<String, Parts>,
    pub access: Option<AccessMark>,
}

/// The hours in which a contact's message makes no notice, in minutes of the
/// day. The end can lie on the next day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Quiet {
    pub from: u16,
    pub to: u16,
}

/// How it stands with the way to Community.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    /// A Home without Community.
    Here,
    Left,
    Live,
    Starting,
    Waiting,
    Reconnecting,
    #[default]
    #[serde(other)]
    NotJoined,
}

impl Way {
    pub fn words(self) -> &'static str {
        match self {
            Self::Here => "On this Home",
            Self::Left => "Left Community",
            Self::Live => "Live",
            Self::Starting => "Connecting to Community…",
            Self::Waiting => "Community is waiting for another Home.",
            Self::Reconnecting => "Reconnecting to Community…",
            Self::NotJoined => "Community not joined",
        }
    }

    /// Whether a message can be sent now.
    pub fn takes_messages(self) -> bool {
        matches!(self, Self::Here | Self::Live)
    }
}

/// A row that has a name in its list.
pub trait Keyed {
    fn key(&self) -> &str;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Chat {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub shared: bool,
    /// They are no longer a contact: the messages stay, and none can be sent.
    #[serde(default, deserialize_with = "or_nothing")]
    pub removed: bool,
    /// The contact has a new key that nobody here has confirmed. Nothing can be
    /// written then either, so `removed` is set with it.
    #[serde(default, deserialize_with = "or_nothing")]
    pub on_hold: bool,
    #[serde(default, deserialize_with = "or_nothing")]
    pub unread: bool,
    /// How many messages are unread, when Home counts them.
    #[serde(default, deserialize_with = "or_nothing")]
    pub count: u32,
    /// Its newest message.
    pub last: Option<Line>,
    /// Home could not read the newest message, so nobody knows whether there
    /// is one.
    #[serde(default, deserialize_with = "or_nothing")]
    pub last_unknown: bool,
    /// The first message that was unread when Home looked.
    pub first_unread: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Line {
    #[serde(default, deserialize_with = "or_nothing")]
    pub text: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub at: u64,
    #[serde(default, deserialize_with = "or_nothing")]
    pub own: bool,
}

/// A message that has the words somebody looked for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Hit {
    pub key: String,
    pub conversation: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub chat: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub from: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub mine: bool,
    #[serde(default, deserialize_with = "or_nothing")]
    pub at: u64,
    #[serde(default, deserialize_with = "or_nothing")]
    pub text: String,
}

/// Text that was written in an earlier run and not sent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Unsent {
    pub conversation: String,
    pub text: String,
    pub request: Option<String>,
    /// When only a part of the text went out under that name.
    pub tried: Option<Tried>,
    /// A press of Send left words there, and the person reads so.
    #[serde(default)]
    pub left: bool,
    /// A photo, a file or an answer went under that name too, and is not kept.
    #[serde(default)]
    pub beside: bool,
}

/// The words that Home may have got, and what nobody has sent yet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Tried {
    pub text: String,
    /// Others that went in Community before the rest was written.
    #[serde(default)]
    pub between: Vec<Between>,
    pub rest: String,
    /// In Community the rest can be on its way too, under a name of its own.
    #[serde(default)]
    pub next: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Between {
    pub text: String,
    pub request: String,
}

impl Unsent {
    /// Home has this message, so its words wait no more, and all others do. The same
    /// as `arrived` in Home's `gateway_chat_app_unsent.rs`. Says whether it was here.
    pub fn arrived(&mut self, request: &str) -> bool {
        let first = self.request.clone();
        let mut all = match self.tried.clone() {
            None => vec![(self.text.clone(), first)],
            Some(tried) => {
                let between = tried.between.into_iter();
                let between = between.map(|it| (it.text, Some(it.request)));
                let all = std::iter::once((tried.text, first)).chain(between);
                all.chain([(tried.rest, tried.next)]).collect()
            }
        };
        let Some(at) = all.iter().position(|it| it.1.as_deref() == Some(request)) else {
            return false;
        };
        all.remove(at);
        self.beside &= at > 0;
        // One message alone under its name may have arrived: nobody calls it left.
        self.left &= at == 0 || at < all.len();
        let words: Vec<&str> = all.iter().map(|it| it.0.as_str()).collect();
        self.text = words.join("\n");
        let mut all = all.into_iter();
        let (text, request) = all.next().unwrap_or_default();
        self.request = request;
        self.tried = all.next_back().map(|(rest, next)| Tried {
            text,
            between: all
                .filter_map(|(text, request)| {
                    let request = request?;
                    Some(Between { text, request })
                })
                .collect(),
            rest,
            next,
        });
        true
    }
}

impl Chat {
    /// Why nobody can write here, or nothing.
    pub fn closed(&self) -> &'static str {
        match (self.on_hold, self.removed) {
            (true, _) => "New key: confirm it in People",
            (false, true) => "Removed contact",
            (false, false) => "",
        }
    }
}

impl Keyed for Chat {
    fn key(&self) -> &str {
        &self.id
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Person {
    pub key: String,
    /// Home's name for this person, for a request or for their ID.
    pub person: Option<String>,
    #[serde(default, deserialize_with = "or_nothing")]
    pub name: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub you: bool,
    pub relationship: Option<String>,
    pub chat: Option<String>,
    #[serde(default, deserialize_with = "or_nothing")]
    pub can_add: bool,
    #[serde(default, deserialize_with = "or_nothing")]
    pub online: bool,
    #[serde(default, deserialize_with = "or_nothing")]
    pub seen: u64,
    pub role: Option<String>,
    #[serde(default, deserialize_with = "or_nothing")]
    pub sessions: u64,
    #[serde(default, deserialize_with = "or_nothing")]
    pub device: String,
}

impl Keyed for Person {
    fn key(&self) -> &str {
        &self.key
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Link {
    pub url: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub host: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Attached {
    #[serde(rename = "attachment_id")]
    pub id: String,
    #[serde(rename = "file_name")]
    pub name: String,
    #[serde(rename = "mime_type")]
    pub media_type: String,
    #[serde(rename = "size_bytes")]
    pub size: u64,
    #[serde(rename = "is_image", default, deserialize_with = "or_nothing")]
    pub picture: bool,
}

/// The message that another one answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Answers {
    #[serde(default, deserialize_with = "or_nothing")]
    pub own: bool,
    /// `None` when it is not here any more.
    pub message: Option<String>,
    pub text: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Message {
    pub key: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub own: bool,
    pub who: Option<String>,
    pub person: Option<String>,
    #[serde(default, deserialize_with = "or_nothing")]
    pub at: u64,
    pub kind: Option<String>,
    pub text: Option<String>,
    pub emoji: Option<String>,
    pub link: Option<Link>,
    #[serde(rename = "attachment")]
    pub file: Option<Attached>,
    /// Photos and files that came with it in a contact's chat.
    #[serde(default, deserialize_with = "or_nothing")]
    pub files: Vec<Attached>,
    pub answers: Option<Answers>,
    /// When the contact wrote it, if it came much later.
    pub written: Option<u64>,
    /// When the other Home had it, or when it came here.
    pub arrived: Option<u64>,
    /// The other Home has to be updated before it can take this.
    #[serde(default, deserialize_with = "or_nothing")]
    pub newer: bool,
    /// "", `arrived`, `sending`, `pending`, `held` (it waits until this person
    /// ends a block), `expired`, `stopped`, `unconfirmed` or `unknown`.
    #[serde(default, deserialize_with = "or_nothing")]
    pub state: String,
    pub issue: Option<String>,
    /// Home owns retries for this message, even when Chat is closed.
    #[serde(default, deserialize_with = "or_nothing")]
    pub home_delivers: bool,
    /// It has waited so long that the person should hear why.
    #[serde(default, deserialize_with = "or_nothing")]
    pub long: bool,
    /// The name under which this person sent it.
    pub request: Option<String>,
    /// What cites this message in a question about its file.
    pub message: Option<String>,
    pub conversation: Option<String>,
}

/// A message with nothing but files, in a few words.
pub fn files(count: usize) -> String {
    crate::words::ours(&match count {
        1 => "1 file".into(),
        _ => format!("{count} files"),
    })
}

impl Message {
    /// Everything that can be opened and saved from it.
    pub fn attached(&self) -> impl Iterator<Item = &Attached> {
        self.file.iter().chain(&self.files)
    }

    /// What it says, in a few words.
    pub fn in_short(&self) -> String {
        let text = self.text.as_deref().or(self.emoji.as_deref());
        let text = text.unwrap_or_default().trim();
        let first = self.attached().next();
        match (text.is_empty(), first) {
            (false, _) => text.into(),
            (true, Some(_)) if self.attached().count() > 1 => files(self.attached().count()),
            (true, Some(file)) => file.name.clone(),
            (true, None) => self.link.as_ref().map_or("", |link| &link.title).into(),
        }
    }
}

impl Keyed for Message {
    fn key(&self) -> &str {
        &self.key
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Guest {
    pub id: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub name: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub device: String,
    #[serde(default, alias = "since", deserialize_with = "or_nothing")]
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Member {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "or_nothing")]
    pub role: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Invite {
    pub id: String,
    #[serde(default, deserialize_with = "or_nothing")]
    pub ends: u64,
}

/// Who may come into the room of this Home, and who is there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Access {
    pub open: bool,
    /// People without a Home may ask to join with the link.
    #[serde(default, deserialize_with = "or_nothing")]
    pub door: bool,
    pub why: Option<String>,
    pub link: Option<String>,
    pub guests_ask: bool,
    pub members_invite: bool,
    pub members_host: bool,
    pub waiting: Vec<Guest>,
    pub guests: Vec<Guest>,
    pub members: Vec<Member>,
    pub invites: Vec<Invite>,
}

/// Home's no, with its reason in one word for this app and in a sentence for
/// the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct No {
    pub code: String,
    pub words: String,
    pub more: serde_json::Value,
}

pub const SILENT: &str = "Home is not answering. Chat keeps trying.";
/// What Home's door says to a call that Home had and did not answer in time.
const NO_ANSWER: [&str; 2] = [
    "Home did not answer. Try again.",
    "Home needs longer than usual. Look here again before you repeat this.",
];

impl No {
    pub fn silent() -> Self {
        Self {
            code: "silent".into(),
            words: SILENT.into(),
            more: serde_json::Value::Null,
        }
    }

    /// Asked again later, Home may do it.
    pub fn passes(&self) -> bool {
        !matches!(self.code.as_str(), "refused" | "denied" | "visitor")
    }

    /// The sentence for the person. Home has said it in their language. What
    /// stands for no answer, nobody has said again before it came here.
    pub fn said(&self) -> String {
        match self.words == SILENT || NO_ANSWER.contains(&self.words.as_str()) {
            true => self.words.clone(),
            false => crate::words::theirs(&self.words),
        }
    }
}

/// Reads one answer of Home: `{"status":"ok","data":…}`, or its no.
pub fn read(bytes: &[u8]) -> Result<serde_json::Value, No> {
    #[derive(Deserialize)]
    struct Answer {
        status: String,
        #[serde(default, deserialize_with = "or_nothing")]
        code: String,
        #[serde(default, deserialize_with = "or_nothing")]
        message: String,
        #[serde(default, deserialize_with = "or_nothing")]
        reason: serde_json::Value,
        #[serde(default, deserialize_with = "or_nothing")]
        data: serde_json::Value,
    }
    let answer: Answer = serde_json::from_slice(bytes).map_err(|_| No::silent())?;
    if answer.status == "ok" {
        return Ok(answer.data);
    }
    let mut more = answer.data;
    if let (Some(more), Some(reason)) = (more.as_object_mut(), answer.reason.as_str()) {
        more.insert("reason".into(), reason.into());
    }
    let words = match answer.message.is_empty() {
        true => SILENT.into(),
        false => answer.message,
    };
    Err(No {
        code: answer.code,
        words,
        more,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Home says `null` for what it does not know. Such a row stays a row.
    #[test]
    fn what_home_does_not_know_leaves_the_rest_readable() {
        let person = json!({
            "key": "p1", "person": null, "name": "Ann", "you": false, "relationship": null,
            "chat": null, "can_add": null, "online": null, "seen": null, "role": null,
            "sessions": null, "device": null, "something_new": 7,
        });
        let person: Person = serde_json::from_value(person).unwrap();
        assert_eq!((person.name.as_str(), person.seen), ("Ann", 0));
        let message = json!({
            "key": "m1", "own": false, "who": "Ann", "at": null, "kind": "text", "text": "hi",
            "person": null, "state": null, "issue": null, "long": null, "request": null,
        });
        let message: Message = serde_json::from_value(message).unwrap();
        assert_eq!(message.text.as_deref(), Some("hi"));
        let guest = json!({ "id": "s1", "name": "Ben", "device": null, "since": null });
        let guest: Guest = serde_json::from_value(guest).unwrap();
        assert_eq!((guest.name.as_str(), guest.at), ("Ben", 0));
        assert!(serde_json::from_value::<Person>(json!({ "name": "no key" })).is_err());
    }

    /// Chat knows these two of Home's sentences word for word.
    #[test]
    fn no_answer_in_time_is_said_in_the_language_of_the_person() {
        let home = include_str!("../../../../words/en/server.json");
        let german = crate::words::Words::of("de");
        for words in NO_ANSWER {
            assert!(home.contains(&format!("\"{words}\"")), "{words}");
            let no = json!({ "status": "error", "code": "timeout", "message": words });
            let no = read(no.to_string().as_bytes()).unwrap_err();
            assert_ne!(german.say(&no.said()), words);
        }
    }

    #[test]
    fn an_answer_is_the_data_or_the_no_with_its_words() {
        let read = |answer: serde_json::Value| read(answer.to_string().as_bytes());
        assert_eq!(read(json!({ "status": "ok", "data": 5 })), Ok(json!(5)));
        let no = json!({
            "status": "error", "code": "unsupported", "message": "No.", "reason": "folder",
            "data": { "link": null },
        });
        let no = read(no).unwrap_err();
        assert_eq!(
            (no.code.as_str(), no.words.as_str()),
            ("unsupported", "No.")
        );
        assert_eq!(no.more, json!({ "link": null, "reason": "folder" }));
        let bare = json!({ "status": "error", "code": "gone", "message": null, "data": null });
        assert_eq!(read(bare).unwrap_err().words, SILENT);
        assert_eq!(super::read(b"<html>").unwrap_err(), No::silent());
    }
}
