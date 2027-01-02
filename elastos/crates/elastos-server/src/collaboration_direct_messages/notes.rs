//! What this Home notes about one person's direct messages, beside the signed
//! messages: which still wait for a friend's Home, which the person deleted or
//! has not read, and their quiet hours. It never leaves this Home.
//!
//! A waiting note is the person's own order to deliver one message. It was
//! given in a signed-in session, and Home keeps to it until the message has
//! arrived, the person deletes it, or the contact is removed.

use super::content::{DirectFile, DirectReply};
use super::*;

pub(super) const NOTES_OBJECT: &str = ".AppData/ElastOS/Chat/direct-notes.json";
const NOTES_SCHEMA: &str = "elastos.chat.direct-notes/v1";
/// Deleted messages that Home remembers, so that a late second copy does not
/// bring one back. The oldest gives way.
const MAX_DELETED: usize = 4_096;
/// As many as there can be messages. The oldest gives way.
const MAX_PLAIN_ANSWERS: usize = MAX_DIRECT_MESSAGES;
const MAX_UNREAD_PER_CONVERSATION: usize = 1_000;
/// Only the message at which Home stopped has no receipt. So many later ones, of all
/// chats together, can come before it does again. The oldest gives way.
pub(super) const MAX_TOLD: usize = 256;
const MINUTES_A_DAY: u16 = 24 * 60;

static NOTES_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Notes {
    schema: String,
    local_profile_did: String,
    #[serde(default)]
    pub(super) waiting: Vec<Waiting>,
    #[serde(default)]
    pub(super) deleted: VecDeque<Deleted>,
    #[serde(default)]
    pub(super) unread: BTreeMap<String, Unread>,
    /// The last messages that were marked as new, read or not: conversation and name,
    /// and in the line after the name what it said. An earlier version has the name.
    /// When Home stops before the receipt of one, it comes again, perhaps after others,
    /// and may have been read by then.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub(super) told_lately: VecDeque<(String, String)>,
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub(super) plain_answers: VecDeque<PlainAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) quiet_hours: Option<QuietHours>,
    /// From this number on a line says when it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) lines_from: Option<u64>,
    /// These stand for notes that Home could not read.
    #[serde(skip)]
    pub(super) unreadable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Waiting {
    pub(super) request_id: String,
    pub(super) conversation_id: String,
    pub(super) written_at: u64,
    /// The friend's Home answered that it takes no photos and files yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) needs_newer_home: bool,
    /// Where the friend's Home shows what this person wrote before it, once that
    /// is later than `written_at`. It holds whatever becomes of those messages here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) behind: Option<u64>,
}

/// A message is named by its request id and by who wrote it: an envelope that
/// Home made again has another message id.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Deleted {
    pub(super) conversation_id: String,
    pub(super) request_id: String,
    pub(super) incoming: bool,
    /// What a friend's message said, as `marks_of` has it: other words under the
    /// same name are another message. Empty for a message of this person, whose
    /// names their own Home gives, and in a note of an earlier version, which
    /// stands for every message of that name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) said: Vec<String>,
}

/// One mark for the words of a message and one for each file, in their order.
pub(super) fn marks_of(content: &DirectMessageContent) -> Vec<String> {
    let id = &content.request_id;
    let words = mark(id, serde_json::json!(content.text));
    let files = content.files.iter().map(|file| mark_of_file(id, file));
    std::iter::once(words).chain(files).collect()
}

/// The same in one mark for the whole message.
pub(super) fn mark_of(content: &DirectMessageContent) -> String {
    mark(&content.request_id, serde_json::json!(marks_of(content)))
}

fn mark_of_file(request_id: &str, file: &DirectFile) -> String {
    let (id, name, kind) = (&file.id, &file.name, &file.media_type);
    let what = serde_json::json!([id, name, kind, file.size, file.sha256]);
    mark(request_id, what)
}

fn mark(request_id: &str, what: serde_json::Value) -> String {
    let said = serde_json::json!([request_id, what]).to_string();
    hex::encode(crate::crypto::sha256_of_file_bytes(said.as_bytes()))
}

/// An answer of this person that went to an older Home as plain words. What it
/// answers stays known here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct PlainAnswer {
    pub(super) request_id: String,
    pub(super) answers: DirectReply,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Unread {
    /// The request ids of the friend's messages, oldest first.
    pub(super) messages: Vec<String>,
    /// The person marked them unread, so reading along does not clear them.
    #[serde(default)]
    pub(super) kept: bool,
}

/// From one minute of the day to another, in the clock of whoever looks. The
/// end can lie on the next day.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuietHours {
    pub from: u16,
    pub to: u16,
}

impl QuietHours {
    pub(crate) fn valid(self) -> bool {
        self.from < MINUTES_A_DAY && self.to < MINUTES_A_DAY && self.from != self.to
    }
}

impl Notes {
    fn deleted_under<'a>(
        &'a self,
        conversation: &'a str,
        request_id: &'a str,
        incoming: bool,
    ) -> impl Iterator<Item = &'a Deleted> {
        self.deleted.iter().filter(move |note| {
            note.incoming == incoming
                && note.request_id == request_id
                && note.conversation_id == conversation
        })
    }

    /// Whether the person deleted this message, whatever envelope it comes in.
    pub(super) fn is_deleted(
        &self,
        conversation: &str,
        content: &DirectMessageContent,
        incoming: bool,
    ) -> bool {
        self.deleted_under(conversation, &content.request_id, incoming)
            .any(|note| note.said.is_empty() || note.said == marks_of(content))
    }

    /// The same for a message of this person, by its name alone.
    pub(super) fn is_own_deleted(&self, conversation: &str, request_id: &str) -> bool {
        self.is_any_deleted(conversation, request_id, false)
    }

    /// Whether the person deleted a message of that name, whatever it said.
    pub(super) fn is_any_deleted(
        &self,
        conversation: &str,
        request_id: &str,
        incoming: bool,
    ) -> bool {
        let mut notes = self.deleted_under(conversation, request_id, incoming);
        notes.next().is_some()
    }

    /// Whether this file belongs to a friend's message that the person deleted. A
    /// part does not say the words of its message. So the very same file, with its
    /// own id, sent once more under the name with other words is not taken, and that
    /// message gets no receipt. Homes give each file that is sent an id of its own.
    pub(super) fn is_file_deleted(
        &self,
        conversation: &str,
        request_id: &str,
        file: &DirectFile,
    ) -> bool {
        let mut notes = self.deleted_under(conversation, request_id, true);
        notes.any(|note| {
            let mut files = note.said.iter().skip(1);
            note.said.is_empty() || files.any(|said| *said == mark_of_file(request_id, file))
        })
    }

    /// Why no message of this person goes out.
    pub(super) fn issue(&self) -> Option<DirectDeliveryIssue> {
        self.unreadable
            .then_some(DirectDeliveryIssue::ChatNotesUnreadable)
    }

    pub(super) fn saved(&self, recorded_at: u64, receipt_at: Option<u64>) -> Saved {
        match self.lines_from {
            Some(from) if from <= recorded_at => Saved::InOrder(receipt_at.unwrap_or(recorded_at)),
            _ => Saved::ByTheClock(recorded_at),
        }
    }

    pub(super) fn waits(&self, request_id: &str) -> bool {
        self.waiting
            .iter()
            .any(|note| note.request_id == request_id)
    }

    pub(super) fn needs_newer_home(&self, request_id: &str) -> bool {
        let mut waiting = self.waiting.iter();
        waiting.any(|note| note.needs_newer_home && note.request_id == request_id)
    }

    pub(super) fn plain_answer(&self, request_id: &str) -> Option<DirectReply> {
        let mut known = self.plain_answers.iter();
        known
            .find(|note| note.request_id == request_id)
            .map(|note| note.answers.clone())
    }

    pub(super) fn unread_count(&self, conversation: &str) -> usize {
        self.unread
            .get(conversation)
            .map_or(0, |unread| unread.messages.len())
    }
}

/// The quiet hours of the person behind this contact store, for whoever raises
/// a notice. Notes that cannot be read name none.
pub(crate) fn quiet_hours_of(
    contacts: &crate::collaboration_contact_store::CollaborationContactStore,
) -> Option<QuietHours> {
    let uri = format!("{}/{NOTES_OBJECT}", contacts.localhost_root());
    let path = elastos_common::localhost::rooted_localhost_fs_path(contacts.data_root(), &uri)?;
    if !path.exists() {
        return None;
    }
    let bytes = read_principal_root_object(
        contacts.data_root(),
        contacts.principal_id(),
        contacts.localhost_root(),
        &uri,
        &path,
    )
    .ok()?;
    let notes: Notes = serde_json::from_slice(&bytes).ok()?;
    (notes.local_profile_did == contacts.local_profile_did())
        .then_some(notes.quiet_hours)
        .flatten()
}

impl DirectMessageStore {
    pub(super) fn notes(&self) -> anyhow::Result<Notes> {
        let empty = Notes {
            schema: NOTES_SCHEMA.to_string(),
            local_profile_did: self.local_profile_did().to_string(),
            ..Notes::default()
        };
        let Some(bytes) = self.read_chat_object(NOTES_OBJECT)? else {
            return Ok(empty);
        };
        let notes: Notes = serde_json::from_slice(&bytes).context("invalid direct notes")?;
        if notes.schema != empty.schema || notes.local_profile_did != empty.local_profile_did {
            anyhow::bail!("direct notes belong to another Profile or version");
        }
        Ok(notes)
    }

    /// For showing messages: notes that cannot be read hide nothing, and a
    /// message that has not arrived waits.
    pub(super) fn notes_or_none(&self) -> Notes {
        self.notes().unwrap_or_else(|error| {
            tracing::warn!(%error, "direct notes cannot be read");
            Notes {
                unreadable: true,
                ..Notes::default()
            }
        })
    }

    /// Changes the notes. What cannot be read is not written over.
    pub(super) fn note<T>(&self, change: impl FnOnce(&mut Notes) -> T) -> anyhow::Result<T> {
        let _guard = NOTES_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("direct notes lock is poisoned"))?;
        let before = self.notes()?;
        let mut notes = before.clone();
        let result = change(&mut notes);
        while notes.deleted.len() > MAX_DELETED {
            notes.deleted.pop_front();
        }
        while notes.plain_answers.len() > MAX_PLAIN_ANSWERS {
            notes.plain_answers.pop_front();
        }
        while notes.told_lately.len() > MAX_TOLD {
            notes.told_lately.pop_front();
        }
        if notes != before {
            self.write_chat_object(NOTES_OBJECT, &serde_json::to_vec(&notes)?)?;
        }
        Ok(result)
    }

    /// The number of the next line. It is the second of the clock, or one more
    /// than the highest while the clock is not past that one. So the lines of both
    /// files have one order, whatever becomes of the clock or of other lines.
    pub(super) fn next_line(&self, state: &DirectMessageState, now: u64) -> anyhow::Result<u64> {
        let numbers = state.messages.iter().map(|entry| entry.recorded_at);
        let next = numbers
            .max()
            .map_or(now, |last| now.max(last.saturating_add(1)));
        let from = match self.notes()?.lines_from {
            Some(from) => from,
            // Before the line itself: Home can stop between the two.
            None => self.note(|notes| *notes.lines_from.get_or_insert(next))?,
        };
        Ok(next.max(from))
    }

    pub(super) fn note_waiting(&self, waiting: Waiting) -> anyhow::Result<()> {
        let known = self.note(|notes| {
            let known = notes.waits(&waiting.request_id);
            if !known {
                notes.waiting.push(waiting);
            }
            known
        })?;
        // An order that was found may have been left by a stop.
        if known {
            self.confirm()?;
        }
        Ok(())
    }

    /// What the friend's Home answered last about this waiting message.
    pub(super) fn note_newer_home(&self, request_id: &str, needs: bool) -> anyhow::Result<()> {
        self.note(|notes| {
            let mut waiting = notes.waiting.iter_mut();
            if let Some(note) = waiting.find(|note| note.request_id == request_id) {
                note.needs_newer_home = needs;
            }
        })
    }

    /// A message goes out that stands at `at` in the friend's chat. What waits
    /// behind it, all but the `tried` ones, stands no earlier.
    pub(super) fn note_behind(
        &self,
        conversation: &str,
        tried: &BTreeSet<String>,
        at: u64,
    ) -> anyhow::Result<()> {
        self.note(|notes| {
            for note in &mut notes.waiting {
                if note.conversation_id == conversation
                    && !tried.contains(&note.request_id)
                    && note.written_at < at
                {
                    note.behind = note.behind.max(Some(at));
                }
            }
        })
    }

    pub(super) fn note_plain_answer(
        &self,
        request_id: &str,
        answers: DirectReply,
    ) -> anyhow::Result<()> {
        self.note(|notes| {
            if notes.plain_answer(request_id).is_none() {
                notes.plain_answers.push_back(PlainAnswer {
                    request_id: request_id.to_string(),
                    answers,
                });
            }
        })
    }

    pub(super) fn note_arrived(&self, request_id: &str) -> anyhow::Result<()> {
        self.note(|notes| notes.waiting.retain(|note| note.request_id != request_id))
    }

    /// Marks a message as new. `false` when it came `again`, was marked before and has
    /// been read since.
    pub(super) fn note_unread(
        &self,
        conversation: &str,
        request_id: &str,
        said: &str,
        again: bool,
    ) -> anyhow::Result<bool> {
        self.note(|notes| {
            let (key, id) = (conversation.to_string(), request_id.to_string());
            let name = (key.clone(), format!("{id}\n{said}"));
            let told = notes.told_lately.contains(&name)
                || notes.told_lately.contains(&(key.clone(), id.clone()));
            if !told {
                notes.told_lately.push_back(name);
            }
            let unread = notes.unread.get(&key);
            if unread.is_some_and(|unread| unread.messages.contains(&id)) {
                return true;
            }
            if again && told {
                return false;
            }
            let unread = notes.unread.entry(key).or_default();
            unread.messages.push(id);
            if unread.messages.len() > MAX_UNREAD_PER_CONVERSATION {
                unread.messages.remove(0);
            }
            true
        })
    }

    pub(super) fn note_read(&self, conversation: &str) -> anyhow::Result<()> {
        self.note(|notes| {
            notes.unread.remove(conversation);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_are_two_different_minutes_of_the_day() {
        let hours = |from, to| QuietHours { from, to };
        assert!(hours(22 * 60, 7 * 60).valid() && hours(0, 1439).valid());
        for wrong in [hours(60, 60), hours(1440, 60), hours(60, 1440)] {
            assert!(!wrong.valid(), "{wrong:?}");
        }
    }

    #[test]
    fn a_file_belongs_to_the_deleted_message_that_named_it() {
        let file = |id: &str| DirectFile {
            id: id.repeat(32),
            name: "beach.jpg".into(),
            media_type: "image/jpeg".into(),
            size: 10,
            sha256: "b".repeat(64),
        };
        let content = DirectMessageContent {
            request_id: "m".into(),
            files: vec![file("a")],
            ..Default::default()
        };
        let deleted = |incoming, said| Deleted {
            conversation_id: "c".into(),
            request_id: "m".into(),
            incoming,
            said,
        };
        let of = |note: Deleted| Notes {
            deleted: [note].into(),
            ..Notes::default()
        };
        let is = |notes: &Notes, id: &str| notes.is_file_deleted("c", "m", &file(id));
        let now = of(deleted(true, marks_of(&content)));
        assert!(is(&now, "a") && !is(&now, "c"));
        // An earlier version did not note what the message said.
        let before = of(deleted(true, Vec::new()));
        assert!(is(&before, "a") && is(&before, "c"));
        assert!(before.is_deleted("c", &content, true) && !before.is_deleted("d", &content, true));
        // A message of this person is not one of the friend.
        assert!(!is(&of(deleted(false, Vec::new())), "a"));
    }

    #[test]
    fn what_waits_is_deleted_or_unread_is_known_after_an_undo() {
        let notes: Notes = serde_json::from_value(serde_json::json!({
            "schema": NOTES_SCHEMA, "local_profile_did": "me",
            "waiting": [{"request_id": "a", "conversation_id": "c", "written_at": 1}],
            "deleted": [
                {"conversation_id": "c", "request_id": "b", "incoming": true},
                {"conversation_id": "c", "request_id": "g", "incoming": true, "said": ["e"]},
            ],
            "unread": {"c": {"messages": ["d"], "kept": true}},
            "told_lately": [["c", "d"]],
            "plain_answers": [{"request_id": "e", "answers": {"request_id": "f", "own": false}}],
            "quiet_hours": {"from": 0, "to": 60},
            "lines_from": 5,
        }))
        .unwrap();
        let later = crate::home_secrets::of_a_later_version(
            &notes,
            &[
                "",
                "/waiting/0",
                "/deleted/0",
                "/deleted/1",
                "/unread/c",
                "/plain_answers/0",
                "/quiet_hours",
            ],
        );
        assert_eq!(serde_json::from_value::<Notes>(later).unwrap(), notes);
        // The first one is as the released version writes it: it says no words, so it
        // counts for each message of that name. The second one is for its own.
        let content = |id: &str| DirectMessageContent {
            request_id: id.into(),
            text: "words".into(),
            ..Default::default()
        };
        assert!(notes.is_deleted("c", &content("b"), true));
        assert!(!notes.is_deleted("c", &content("g"), true));
        // The name of the last one alone, as builds before this one kept it.
        let mut before = serde_json::to_value(&notes).unwrap();
        before["told"] = serde_json::json!({"c": "d"});
        assert_eq!(serde_json::from_value::<Notes>(before).unwrap(), notes);
    }
}
