//! The saved conversations: `localhost://assistant/workspace-v2`, the same
//! record that today's page reads and writes.
//!
//! A person can have thousands of conversations in up to 8 MiB. So each one
//! stays as the letters Home sent, with a short head beside it for the list,
//! and only the open one is taken apart. A field this app does not know goes
//! back exactly as it came.

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};

use crate::data::{self, words, Fields, Now};
use crate::{merge, migrate};

pub const SCHEMA: &str = "elastos.assistant.workspace/v2";
/// Home keeps at most this much, with the old records it guards beside it.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// From here on a person hears that the room gets short.
pub const MUCH: usize = 6 * 1024 * 1024;
pub const NEW_CHAT: &str = "New chat";

/// JSON as it came, shared between the last saved record and the one of now.
pub type Raw = Rc<str>;

/// What the list shows of a conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Head {
    pub title: String,
    pub pinned: bool,
    pub archived: bool,
    pub earlier: bool,
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub updated: u64,
    pub copy_of: bool,
    pub recovered: bool,
    pub makes_pictures: bool,
    /// Nothing was asked and nothing is written in it.
    pub blank: bool,
}

#[derive(Clone, Debug)]
pub struct Chat {
    pub id: String,
    pub raw: Raw,
    pub head: Head,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub raw: Raw,
}

/// The whole document. `top` holds every field but the two lists.
#[derive(Clone, Debug, Default)]
pub struct Document {
    pub top: BTreeMap<String, Raw>,
    pub chats: Vec<Chat>,
    pub projects: Vec<Project>,
}

/// An answer of Home to `get`.
#[derive(Debug)]
pub struct Saved {
    pub revision: u64,
    pub document: Document,
    /// Names the old records that this document was made from, once.
    pub taken_over: Option<String>,
}

/// A record that is an object, without looking into it.
struct Record;

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Record;
            fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
                out.write_str("an object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Record, M::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Record)
            }
        }
        from.deserialize_map(Any)
    }
}

#[derive(Deserialize)]
struct Draft<'a> {
    #[serde(default)]
    text: Option<String>,
    #[serde(default, borrow)]
    parts: Option<Vec<&'a RawValue>>,
}

impl Draft<'_> {
    fn empty(&self) -> bool {
        self.text.as_deref().unwrap_or_default().is_empty()
            && self.parts.as_ref().is_none_or(Vec::is_empty)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Studio {
    #[serde(default)]
    studio_draft: Option<String>,
    #[serde(default)]
    active_run: Option<Record>,
    #[serde(default)]
    studio_history: Option<Vec<Record>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Glance<'a> {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    mode: Option<Value>,
    #[serde(default)]
    group: Option<Value>,
    #[serde(default)]
    pinned: Option<Value>,
    #[serde(default)]
    archived: Option<Value>,
    #[serde(default)]
    project_id: Option<Value>,
    #[serde(default)]
    tags: Option<Value>,
    #[serde(default)]
    updated_at: Option<Value>,
    #[serde(default)]
    forked_from: Option<IgnoredAny>,
    #[serde(default)]
    recovery_identity: Option<IgnoredAny>,
    #[serde(default)]
    messages: Option<Vec<Record>>,
    #[serde(default, borrow)]
    composer_draft: Option<Draft<'a>>,
    #[serde(default, borrow)]
    chat_composer_draft: Option<Draft<'a>>,
    #[serde(default)]
    last_turn: Option<IgnoredAny>,
    #[serde(default)]
    studio: Option<Studio>,
    #[serde(default)]
    model_selection: Option<Choice>,
}

/// Which model a person chose. `selectedModelCid` names the model itself and
/// goes on when Home offers it under another id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    #[serde(default)]
    pub live_offer_id: Option<String>,
    #[serde(default)]
    pub selected_model_cid: Option<String>,
}

impl Choice {
    fn sound(&self) -> bool {
        self.selected_model_cid.is_none()
            || self
                .live_offer_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty() && id.len() <= 200)
    }

    pub fn is_none(&self) -> bool {
        self.selected_model_cid.is_none()
            && self.live_offer_id.as_deref().unwrap_or_default().is_empty()
    }
}

fn truthy(value: &Option<Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(_) => true,
    }
}

const NOT_KNOWN: &str = "a part of the record is not as this app knows it";

impl Chat {
    pub fn of(raw: Raw) -> Result<Self, String> {
        let glance: Glance =
            serde_json::from_str(&raw).map_err(|error| format!("{NOT_KNOWN}: {error}"))?;
        if glance.id.is_empty() || glance.model_selection.as_ref().is_some_and(|c| !c.sound()) {
            return Err(NOT_KNOWN.into());
        }
        let drafts = [&glance.composer_draft, &glance.chat_composer_draft];
        let studio = glance.studio.as_ref();
        let head = Head {
            title: data::label(glance.title.as_deref().unwrap_or("Chat"), 200, "Chat"),
            pinned: truthy(&glance.pinned),
            archived: truthy(&glance.archived),
            earlier: glance.group == Some(json!("Earlier")),
            project: match glance.project_id {
                Some(Value::String(id)) if !id.is_empty() => Some(id),
                _ => None,
            },
            tags: match glance.tags {
                Some(Value::Array(tags)) => tags
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|tag| !tag.trim().is_empty())
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            },
            updated: data::number(glance.updated_at.as_ref()),
            copy_of: glance.forked_from.is_some(),
            recovered: glance.recovery_identity.is_some(),
            makes_pictures: glance.mode == Some(json!("studio")),
            blank: glance.messages.as_ref().is_none_or(Vec::is_empty)
                && drafts
                    .iter()
                    .all(|draft| draft.as_ref().is_none_or(Draft::empty))
                && glance.last_turn.is_none()
                && studio.is_none_or(|studio| {
                    studio
                        .studio_draft
                        .as_deref()
                        .unwrap_or_default()
                        .is_empty()
                        && studio.active_run.is_none()
                        && studio.studio_history.as_ref().is_none_or(Vec::is_empty)
                }),
        };
        let id = glance.id;
        Ok(Self { id, raw, head })
    }

    pub fn from_fields(fields: &Fields) -> Result<Self, String> {
        let raw = serde_json::to_string(fields).map_err(|error| error.to_string())?;
        Self::of(raw.into())
    }

    pub fn fields(&self) -> Result<Fields, String> {
        serde_json::from_str(&self.raw).map_err(|error| error.to_string())
    }
}

impl Project {
    pub fn of(raw: Raw) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Named {
            id: String,
            #[serde(default)]
            title: Option<String>,
        }
        let named: Named =
            serde_json::from_str(&raw).map_err(|error| format!("{NOT_KNOWN}: {error}"))?;
        if named.id.is_empty() {
            return Err(NOT_KNOWN.into());
        }
        Ok(Self {
            id: named.id,
            title: data::label(named.title.as_deref().unwrap_or_default(), 200, "Project"),
            raw,
        })
    }
}

fn raws(raw: Option<&RawValue>) -> Result<Vec<Raw>, String> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let list: Vec<&RawValue> =
        serde_json::from_str(raw.get()).map_err(|_| NOT_KNOWN.to_string())?;
    Ok(list.into_iter().map(|item| item.get().into()).collect())
}

fn unique<'a>(ids: impl Iterator<Item = &'a String>) -> bool {
    let mut seen = HashSet::new();
    ids.into_iter().all(|id| seen.insert(id))
}

impl Document {
    /// `None` is a workspace nobody has written yet. A record of another kind
    /// is refused whole, so nothing is ever saved over it.
    pub fn of(raw: Option<&str>) -> Result<Self, String> {
        let Some(raw) = raw else {
            return Ok(Self::default());
        };
        let mut top: BTreeMap<String, &RawValue> =
            serde_json::from_str(raw).map_err(|_| NOT_KNOWN.to_string())?;
        if top.is_empty() {
            return Ok(Self::default());
        }
        let known = top.get("v").is_some_and(|v| v.get().trim() == "1");
        let choice: Choice = serde_json::from_str(raw).map_err(|_| NOT_KNOWN.to_string())?;
        if !known || !choice.sound() {
            return Err(NOT_KNOWN.into());
        }
        if let Some(draft) = top.get("composerDraft") {
            serde_json::from_str::<Draft>(draft.get()).map_err(|_| NOT_KNOWN.to_string())?;
        }
        if let Some(turns) = top.get("usageTurns") {
            serde_json::from_str::<Vec<Record>>(turns.get()).map_err(|_| NOT_KNOWN.to_string())?;
        }
        let chats = raws(top.remove("sessions"))?;
        let projects = raws(top.remove("projects"))?;
        let document = Self {
            chats: chats.into_iter().map(Chat::of).collect::<Result<_, _>>()?,
            projects: projects
                .into_iter()
                .map(Project::of)
                .collect::<Result<_, _>>()?,
            top: top
                .into_iter()
                .map(|(key, raw)| (key, raw.get().into()))
                .collect(),
        };
        document.check()?;
        Ok(document)
    }

    fn check(&self) -> Result<(), String> {
        let sound = unique(self.chats.iter().map(|chat| &chat.id))
            && unique(self.projects.iter().map(|project| &project.id));
        sound.then_some(()).ok_or_else(|| NOT_KNOWN.to_string())
    }

    /// The document as Home keeps it, without a copy of it in between.
    pub fn write(&self, out: &mut String) {
        out.push('{');
        for (key, raw) in &self.top {
            out.push_str(&data::text_of(&json!(key)));
            out.push(':');
            out.push_str(raw);
            out.push(',');
        }
        if !self.top.contains_key("v") {
            out.push_str("\"v\":1,");
        }
        let mut list = |name: &str, raws: &mut dyn Iterator<Item = &Raw>, end: &str| {
            out.push_str(&format!("\"{name}\":["));
            for (index, raw) in raws.enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(raw);
            }
            out.push(']');
            out.push_str(end);
        };
        list(
            "projects",
            &mut self.projects.iter().map(|project| &project.raw),
            ",",
        );
        list(
            "sessions",
            &mut self.chats.iter().map(|chat| &chat.raw),
            "}",
        );
    }

    pub fn size(&self) -> usize {
        let top = self.top.iter().map(|(key, raw)| key.len() + raw.len() + 4);
        let chats = self.chats.iter().map(|chat| chat.raw.len() + 1);
        let projects = self.projects.iter().map(|project| project.raw.len() + 1);
        top.chain(chats).chain(projects).sum::<usize>() + 32
    }

    /// The room it takes at Home, which writes each field on a line of its own.
    /// Counted from the letters, since a person writes while this goes on.
    pub fn size_at_home(&self) -> usize {
        let top = self.top.values().map(|raw| lines_of(raw, 2));
        let chats = self.chats.iter().map(|chat| lines_of(&chat.raw, 3));
        let projects = self
            .projects
            .iter()
            .map(|project| lines_of(&project.raw, 3));
        self.size() + top.chain(chats).chain(projects).sum::<usize>()
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.top.get(key).and_then(|raw| data::parse(raw).ok())
    }

    pub fn set(&mut self, key: &str, value: Value) {
        let raw: Raw = data::text_of(&value).into();
        if self.top.get(key).is_none_or(|old| !data::same(old, &raw)) {
            self.top.insert(key.into(), raw);
        }
    }

    pub fn place(&self, id: &str) -> Option<usize> {
        self.chats.iter().position(|chat| chat.id == id)
    }

    pub fn chat(&self, id: &str) -> Option<&Chat> {
        self.chats.iter().find(|chat| chat.id == id)
    }

    /// Changes one conversation. The others keep their letters.
    pub fn change(&mut self, id: &str, change: impl FnOnce(&mut Fields)) -> Result<(), String> {
        let place = self
            .place(id)
            .ok_or("this conversation is not there any more")?;
        let mut fields = self.chats[place].fields()?;
        change(&mut fields);
        self.chats[place] = Chat::from_fields(&fields)?;
        Ok(())
    }

    /// The same, for `other` as for this one.
    pub fn equals(&self, other: &Self) -> bool {
        self.top.len() == other.top.len()
            && self.chats.len() == other.chats.len()
            && self.projects.len() == other.projects.len()
            && self.top.iter().all(|(key, raw)| {
                other
                    .top
                    .get(key)
                    .is_some_and(|other| data::same(raw, other))
            })
            && std::iter::zip(&self.chats, &other.chats)
                .all(|(a, b)| a.id == b.id && data::same(&a.raw, &b.raw))
            && std::iter::zip(&self.projects, &other.projects)
                .all(|(a, b)| a.id == b.id && data::same(&a.raw, &b.raw))
    }
}

/// The spaces and new lines that Home puts between the letters of this record.
fn lines_of(raw: &str, mut depth: usize) -> usize {
    let (mut more, mut quoted, mut escaped, mut last) = (0, false, false, b' ');
    for letter in raw.bytes() {
        if quoted {
            quoted = escaped || letter != b'"';
            escaped = !escaped && letter == b'\\';
            last = b'"';
            continue;
        }
        match letter {
            b'"' => {
                quoted = true;
                // The first thing in a list or an object stands on a new line.
                more += if matches!(last, b'{' | b'[') {
                    1 + 2 * depth
                } else {
                    0
                };
            }
            b'{' | b'[' => {
                more += if matches!(last, b'[') {
                    1 + 2 * depth
                } else {
                    0
                };
                depth += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                more += if matches!(last, b'{' | b'[') {
                    0
                } else {
                    1 + 2 * depth
                };
            }
            b',' => more += 1 + 2 * depth,
            b':' => more += 1,
            b' ' | b'\n' => continue,
            _ if last == b'[' => more += 1 + 2 * depth,
            _ => {}
        }
        last = letter;
    }
    more
}

/// What Home's answer says. It stands beside the status of the call.
fn inside(answer: &[u8]) -> Result<&str, String> {
    #[derive(Deserialize)]
    struct Answer<'a> {
        #[serde(borrow, default)]
        data: Option<&'a RawValue>,
    }
    let whole = std::str::from_utf8(answer).map_err(|_| NOT_KNOWN.to_string())?;
    let answer: Answer = serde_json::from_str(whole).map_err(|_| NOT_KNOWN.to_string())?;
    Ok(answer.data.map_or(whole, RawValue::get))
}

impl Saved {
    pub fn of(answer: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Answer<'a> {
            schema: String,
            revision: u64,
            #[serde(borrow, default)]
            document: Option<&'a RawValue>,
            #[serde(borrow, default)]
            legacy: Option<&'a RawValue>,
            #[serde(default)]
            migration_revision: Option<String>,
        }
        let answer: Answer =
            serde_json::from_str(inside(answer)?).map_err(|_| NOT_KNOWN.to_string())?;
        if answer.schema != SCHEMA {
            return Err(NOT_KNOWN.into());
        }
        let legacy = answer.legacy.filter(|raw| raw.get() != "null");
        let document = match legacy {
            Some(raw) => migrate::take_over(&data::parse(raw.get())?)?,
            None => Document::of(answer.document.map(RawValue::get))?,
        };
        Ok(Self {
            revision: answer.revision,
            document,
            taken_over: answer.migration_revision,
        })
    }

    /// The body of `put`.
    pub fn body(document: &Document, revision: u64, taken_over: Option<&str>) -> Vec<u8> {
        let mut out = String::with_capacity(document.size() + 256);
        out.push_str(&format!(
            "{{\"schema\":\"{SCHEMA}\",\"if_revision\":{revision},"
        ));
        if let Some(name) = taken_over {
            out.push_str(&format!("\"migration_revision\":{},", json!(name)));
        }
        out.push_str("\"document\":");
        document.write(&mut out);
        out.push('}');
        out.into_bytes()
    }

    /// The revision of the answer to `put`. The document in it is the one that
    /// was sent.
    pub fn revision_of(answer: &[u8]) -> Result<u64, String> {
        #[derive(Deserialize)]
        struct Kept {
            schema: String,
            revision: u64,
        }
        let kept: Kept =
            serde_json::from_str(inside(answer)?).map_err(|_| NOT_KNOWN.to_string())?;
        if kept.schema != SCHEMA {
            return Err(NOT_KNOWN.into());
        }
        Ok(kept.revision)
    }
}

/// The record and what Home has of it.
#[derive(Debug, Default)]
pub struct Workspace {
    pub now: Document,
    kept: Document,
    revision: u64,
    taken_over: Option<String>,
    pub changed: bool,
}

/// What came of two windows that both wrote.
#[derive(Debug, Default)]
pub struct Joined {
    pub both_kept: bool,
    pub copies: BTreeMap<String, String>,
}

impl Workspace {
    pub fn load(answer: &[u8]) -> Result<Self, String> {
        let saved = Saved::of(answer)?;
        let changed = saved.taken_over.is_some() && !saved.document.chats.is_empty();
        Ok(Self {
            kept: if changed {
                Document::default()
            } else {
                saved.document.clone()
            },
            now: saved.document,
            revision: saved.revision,
            taken_over: saved.taken_over,
            changed,
        })
    }

    pub fn body(&self) -> Vec<u8> {
        Saved::body(&self.now, self.revision, self.taken_over.as_deref())
    }

    pub fn too_large(&self) -> bool {
        self.now.size_at_home() > MAX_BYTES - 64 * 1024
    }

    /// Home kept what `body` said at the time of `sent`.
    pub fn stored(&mut self, answer: &[u8], sent: Document) -> Result<(), String> {
        let revision = Saved::revision_of(answer)?;
        if revision != self.revision + 1 {
            return Err("Home did not confirm that it kept this".into());
        }
        self.revision = revision;
        self.taken_over = None;
        self.changed = !self.now.equals(&sent);
        self.kept = sent;
        Ok(())
    }

    /// Another window wrote. Its changes and those of this one come together.
    /// `None`: nobody wrote, and everything is as this window knows it.
    pub fn join(&mut self, answer: &[u8]) -> Result<Option<Joined>, String> {
        let theirs = Saved::of(answer)?;
        if theirs.revision == self.revision {
            return Ok(None);
        }
        let merged = merge::join(&self.kept, &self.now, &theirs.document)?;
        merged.document.check()?;
        self.changed = !merged.document.equals(&theirs.document);
        self.now = merged.document;
        self.kept = theirs.document;
        self.revision = theirs.revision;
        self.taken_over = theirs.taken_over;
        Ok(Some(Joined {
            both_kept: merged.both_kept,
            copies: merged.copies,
        }))
    }
}

/// The message list of a conversation that is taken apart.
pub fn messages(fields: &Fields) -> &[Value] {
    fields
        .get("messages")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub fn messages_mut(fields: &mut Fields) -> &mut Vec<Value> {
    let list = fields.entry("messages").or_insert_with(|| json!([]));
    if !list.is_array() {
        *list = json!([]);
    }
    list.as_array_mut().expect("a list stands here now")
}

pub fn new_chat(id: String, now: Now) -> Fields {
    let mut fields = Fields::new();
    fields.insert("id".into(), id.into());
    fields.insert("title".into(), NEW_CHAT.into());
    fields.insert("group".into(), "Today".into());
    fields.insert("mode".into(), "chat".into());
    fields.insert("messages".into(), json!([]));
    now.stamp(&mut fields, "updatedAt");
    fields
}

/// What a person sees of a message: their own words, or the answer.
pub fn message_text(message: &Fields) -> &str {
    match words(message, "text") {
        "" => words(message, "modelText"),
        text => text,
    }
}

pub fn finds(chat: &Chat, wanted: &Wanted) -> bool {
    if wanted.archived && !chat.head.archived {
        return false;
    }
    if wanted.words.is_empty() {
        // What was put away stands only where a person looks for it.
        return chat.head.archived == wanted.archived;
    }
    let in_tags = || {
        chat.head
            .tags
            .iter()
            .any(|tag| data::has(tag, &wanted.words))
    };
    if wanted.only_tags {
        return in_tags();
    }
    if in_tags() || data::has(&chat.head.title, &wanted.words) {
        return true;
    }
    // Most conversations do not have the words at all; only for one whose
    // letters have them is it worth looking where they stand.
    let escaped = data::text_of(&json!(wanted.words));
    let bare = &escaped[1..escaped.len() - 1];
    if !data::has(&chat.raw, bare) {
        return false;
    }
    let Ok(fields) = chat.fields() else {
        return false;
    };
    messages(&fields)
        .iter()
        .filter_map(Value::as_object)
        .any(|message| {
            let text = match message_text(message) {
                "" => words(message, "thinking"),
                text => text,
            };
            data::has(text, &wanted.words)
        })
}

/// What a person looks for: words, `tag:` or `#` for a tag, `archived:` for
/// conversations that were put away.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    pub words: String,
    pub only_tags: bool,
    pub archived: bool,
}

impl Wanted {
    pub fn of(typed: &str) -> Self {
        let typed = typed.trim().to_lowercase();
        if let Some(rest) = typed.strip_prefix("archived:") {
            let words = rest.trim().to_string();
            return Self {
                words,
                only_tags: false,
                archived: true,
            };
        }
        let tag = typed
            .strip_prefix("tag:")
            .map(|tag| tag.trim().trim_start_matches('#').to_string())
            .or_else(|| {
                let tag = typed.strip_prefix('#')?;
                (!typed.contains(' ')).then(|| tag.trim().to_string())
            });
        match tag {
            Some(words) => Self {
                words,
                only_tags: true,
                archived: false,
            },
            None => Self {
                words: typed,
                only_tags: false,
                archived: false,
            },
        }
    }
}

/// A turn that may still go on somewhere: it was started and nobody saw its
/// end.
pub fn open_turn(turn: &Fields) -> bool {
    let started = ["providerRunId", "createRequestId"]
        .iter()
        .any(|key| !words(turn, key).is_empty());
    let own = matches!(words(turn, "actorCapsule"), "" | "assistant");
    let ended = matches!(
        words(turn, "state"),
        "completed" | "failed" | "stopped" | "interrupted"
    );
    let at_end = data::number(turn.get("completedAt")) > 0;
    let may = turn.get("attachmentAllowed") != Some(&Value::Bool(false));
    started && own && may && !ended && !at_end
}

/// Whether the last question went out from the Home Agent of an older version,
/// whose answers no app may read.
pub fn foreign_turn(turn: &Fields) -> bool {
    !matches!(words(turn, "actorCapsule"), "" | "assistant")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Home keeps the record with `to_vec_pretty`, and its limit counts that.
    #[test]
    fn the_room_at_home_is_counted_as_home_writes_it() {
        let own = json!({ "v": 1, "activeSessionId": "a", "x": { "y": [], "z": {}, "n": [1, 2.5, null, true] },
            "sessions": [
                { "id": "a", "title": "Grüße \"{[,:]}\" \\", "messages": [
                    { "id": "m", "role": "user", "text": "a, b: [c]\n{d}", "parts": [{ "kind": "file", "list": [[1], ["x", "y"]] }] },
                    { "id": "n", "role": "agent", "text": "" },
                ] },
                { "id": "b", "messages": [] },
            ],
            "projects": [{ "id": "p", "title": "P", "rootRef": null }] });
        let document = Document::of(Some(&own.to_string())).unwrap();
        let real = serde_json::to_string_pretty(&json!({ "document": own }))
            .unwrap()
            .len();
        let counted = document.size_at_home();
        assert!(counted.abs_diff(real) < 120, "{counted} and not {real}");
    }
}
