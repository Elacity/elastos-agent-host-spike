//! One person's view of a chat with a friend: what became of each message,
//! what it answers, its files, what is unread, a search in this one chat, and
//! deleting for oneself. Every reader of today's page and of the Chat app asks
//! here, so both show the same.

use super::content::{DirectFile, DirectReply};
use super::files::Whose;
use super::notes::{marks_of, Deleted, Notes, QuietHours};
use super::waiting::{receipt_time, WaitsFor};
use super::*;

/// The messages before and after one that was found.
const AROUND: usize = 8;
const MAX_FOUND: usize = 50;
const EXCERPT_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MessageState {
    /// From the friend.
    Received,
    /// One tick: this Home has it and delivers it until it arrives.
    Waiting,
    /// It waits here too, and nothing goes out: this person blocked the friend.
    /// When the block ends, Home delivers it.
    Held,
    /// Two ticks: the friend's Home has signed that it has the message.
    Arrived,
    /// Sent before Home kept to messages for longer than a day, and not
    /// confirmed in that day. Or the contact was removed.
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ChatMessage {
    pub(crate) message_id: String,
    pub(crate) state: MessageState,
    pub(crate) text: String,
    /// When it was written. The order also accounts for differences between clocks.
    pub(crate) at: u64,
    /// When the friend wrote it, if it came much later. `arrived_at` then says
    /// when it came here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) written_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) arrived_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) waits_for: Option<WaitsFor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) answers: Option<AnsweredMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) files: Vec<ChatFile>,
    /// The name that its writer gave it. The Chat app tries a message again
    /// under it; the page has it from its own list.
    #[serde(skip)]
    pub(crate) request_id: String,
    /// Why it has not arrived, as the last try found.
    #[serde(skip)]
    pub(crate) issue: Option<DirectDeliveryIssue>,
}

/// The message that another one answers, in the words of this Home's own copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AnsweredMessage {
    /// This person wrote it.
    pub(crate) own: bool,
    /// Without these it is not here any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ChatFile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) photo: bool,
    #[serde(skip)]
    pub(crate) media_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ChatDetails {
    pub(crate) conversation_id: String,
    pub(crate) unread: usize,
    /// Home has a mark for this chat, perhaps of a message that is not here.
    #[cfg(unix)]
    #[serde(skip)]
    pub(crate) marked: bool,
    /// The first message that the person has not read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) first_unread: Option<String>,
    pub(crate) messages: Vec<ChatMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FoundMessage {
    pub(crate) message_id: String,
    pub(crate) own: bool,
    pub(crate) at: u64,
    /// The words around the first place where it was found.
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FoundMessages {
    /// How many there are, also when the list is shorter.
    pub(crate) count: usize,
    pub(crate) messages: Vec<FoundMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ChatOverview {
    pub(crate) conversations: Vec<ChatRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) quiet_hours: Option<QuietHours>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ChatRow {
    pub(crate) conversation_id: String,
    pub(crate) unread: usize,
    pub(crate) waiting: usize,
}

/// A chat that this person may read. Made by
/// [`CollaborationDirectMessageService::chat`].
pub(crate) struct FriendChat {
    service: CollaborationDirectMessageService,
    store: DirectMessageStore,
    conversation_id: String,
    /// They are still contacts, so messages go on being delivered.
    current: bool,
    on_hold: bool,
    /// This person blocked them. They are a contact again when that ends.
    blocked: bool,
}

/// One stored message of the chat, taken apart once.
struct Stored {
    message_id: String,
    envelope: String,
    incoming: bool,
    at: u64,
    order_at: Place,
    /// How many of this chat came or went before it.
    before: usize,
    recorded_at: u64,
    created_at: u64,
    expires_at: u64,
    arrived_at: Option<u64>,
    content: DirectMessageContent,
}

fn excerpt(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= EXCERPT_CHARS {
        return words;
    }
    let mut short: String = words.chars().take(EXCERPT_CHARS - 1).collect();
    short.push('…');
    short
}

/// The words around the first match, or `None`. `wanted` is in small letters.
fn found_in(text: &str, wanted: &str) -> Option<String> {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let small = words.to_lowercase();
    let place = small.find(wanted)?;
    let before = small[..place].chars().count();
    let start = before.saturating_sub(EXCERPT_CHARS / 3);
    let mut around: String = words.chars().skip(start).take(EXCERPT_CHARS).collect();
    if start > 0 {
        around.insert(0, '…');
    }
    if start + EXCERPT_CHARS < words.chars().count() {
        around.push('…');
    }
    Some(around)
}

impl CollaborationDirectMessageService {
    fn store_of(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
    ) -> Result<DirectMessageStore, DirectApiError> {
        DirectMessageStore::new(
            contact_store.data_root(),
            contact_store.principal_id(),
            contact_store.localhost_root(),
            self.inner.network.clone(),
            profile.clone(),
            contact_store.local_device_did(),
        )
        .map_err(|_| DirectApiError::Internal)
    }

    /// The chat of one conversation, by the same rule as reading its messages:
    /// with a contact, or with somebody who was one.
    pub(crate) fn chat(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        conversation_id: &str,
    ) -> Result<FriendChat, DirectApiError> {
        let contacts = contact_store
            .snapshot()
            .map_err(|_| DirectApiError::Internal)?;
        let current = contacts
            .contacts()
            .iter()
            .any(|contact| contact.conversation_id() == conversation_id);
        let removed = contacts
            .removed()
            .iter()
            .any(|contact| contact.conversation_id() == conversation_id);
        let on_hold = contacts
            .on_hold()
            .iter()
            .any(|contact| contact.conversation_id() == conversation_id);
        let blocked = contacts
            .withheld()
            .iter()
            .any(|contact| contact.conversation_id() == conversation_id);
        let readable = current
            || on_hold
            || match DECLARED_DIRECT_HISTORY_POLICY {
                DirectHistoryPolicy::ReadableAfterRemoval => removed,
            };
        if !readable {
            return Err(DirectApiError::ForbiddenConversation);
        }
        Ok(FriendChat {
            service: self.clone(),
            store: self.store_of(contact_store, profile)?,
            conversation_id: conversation_id.to_string(),
            current,
            on_hold,
            blocked,
        })
    }

    /// What a list of chats shows beside the names, and the quiet hours.
    pub(crate) fn chat_overview(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
    ) -> Result<ChatOverview, DirectApiError> {
        let store = self.store_of(contact_store, profile)?;
        let notes = store.notes().map_err(|_| DirectApiError::Internal)?;
        let conversations = self
            .conversation_summaries(contact_store)?
            .into_iter()
            .map(|row| ChatRow {
                unread: notes.unread_count(&row.conversation_id),
                waiting: notes
                    .waiting
                    .iter()
                    .filter(|note| note.conversation_id == row.conversation_id)
                    .count(),
                conversation_id: row.conversation_id,
            })
            .collect();
        Ok(ChatOverview {
            conversations,
            quiet_hours: notes.quiet_hours,
        })
    }

    /// The hours in which a friend's message makes no notice. `None` ends them.
    pub(crate) fn set_quiet_hours(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        hours: Option<QuietHours>,
    ) -> Result<(), DirectApiError> {
        if hours.is_some_and(|hours| !hours.valid()) {
            return Err(DirectApiError::InvalidRequest);
        }
        self.store_of(contact_store, profile)?
            .note(|notes| notes.quiet_hours = hours)
            .map_err(|_| DirectApiError::Internal)
    }
}

impl DirectMessageStore {
    /// What an answer to the message with this id names.
    pub(super) fn reply_to(
        &self,
        conversation: &str,
        message_id: &str,
    ) -> anyhow::Result<Option<DirectReply>> {
        for entry in self.load()?.into_iter().flat_map(|state| state.messages) {
            let (_, message) = stored_message(&entry)?;
            if message.conversation_id == conversation && message.message_id == message_id {
                return Ok(Some(DirectReply {
                    request_id: DirectMessageContent::of(&message)?.request_id,
                    own: !entry.incoming,
                }));
            }
        }
        Ok(None)
    }
}

impl FriendChat {
    fn stored(&self, notes: &Notes) -> anyhow::Result<Vec<Stored>> {
        let Some(state) = self.store.load()? else {
            return Ok(Vec::new());
        };
        let mut messages = Vec::new();
        let mut order = MessageOrder::default();
        for entry in &state.messages {
            let (hash, message) = stored_message(entry)?;
            if message.conversation_id != self.conversation_id {
                continue;
            }
            let mut content = DirectMessageContent::of(&message)?;
            if notes.is_deleted(&self.conversation_id, &content, entry.incoming) {
                continue;
            }
            if !entry.incoming && content.reply_to.is_none() {
                content.reply_to = notes.plain_answer(&content.request_id);
            }
            let at = time_of(
                entry.incoming,
                entry.recorded_at,
                &content,
                message.created_at,
            );
            let arrived_at = receipt_time(&state.receipts, &hash)?;
            messages.push(Stored {
                message_id: message.message_id,
                incoming: entry.incoming,
                before: messages.len(),
                recorded_at: entry.recorded_at,
                at,
                order_at: order.key(
                    &self.conversation_id,
                    entry.incoming,
                    at,
                    notes.saved(entry.recorded_at, arrived_at),
                    &content,
                ),
                created_at: message.created_at,
                expires_at: message.expires_at,
                arrived_at,
                envelope: hash,
                content,
            });
        }
        // The same order as `message_summaries`.
        messages.sort_by_key(|message| message.order_at);
        Ok(messages)
    }

    #[cfg(test)]
    pub(crate) fn details(
        &self,
        around: Option<&str>,
        now: u64,
    ) -> Result<ChatDetails, DirectApiError> {
        self.details_of(around, 0, now)
    }

    /// The messages that came or went last, or those around one of them. One
    /// that comes late is shown, however far back it stands. `count` says how
    /// many Chat shows, once the person has asked for earlier ones.
    pub(crate) fn details_of(
        &self,
        around: Option<&str>,
        count: usize,
        now: u64,
    ) -> Result<ChatDetails, DirectApiError> {
        let notes = self.store.notes_or_none();
        let all = self.stored(&notes).map_err(|_| DirectApiError::Internal)?;
        let (shown, from) = match around {
            None => {
                let from = all
                    .len()
                    .saturating_sub(count.max(MAX_DIRECT_MESSAGE_READ_RECORDS));
                (0..all.len(), from)
            }
            Some(id) => {
                let place = all
                    .iter()
                    .position(|message| message.message_id == id)
                    .ok_or(DirectApiError::InvalidRequest)?;
                let end = (place + AROUND + 1).min(all.len());
                (place.saturating_sub(AROUND)..end, 0)
            }
        };
        let unread = notes.unread.get(&self.conversation_id);
        let is_unread = |message: &Stored| {
            message.incoming
                && unread
                    .is_some_and(|unread| unread.messages.contains(&message.content.request_id))
        };
        Ok(ChatDetails {
            conversation_id: self.conversation_id.clone(),
            unread: all.iter().filter(|message| is_unread(message)).count(),
            #[cfg(unix)]
            marked: unread.is_some_and(|unread| !unread.messages.is_empty()),
            first_unread: all
                .iter()
                .find(|message| is_unread(message))
                .map(|message| message.message_id.clone()),
            messages: all[shown]
                .iter()
                .filter(|message| message.before >= from)
                .map(|message| self.shown(message, &all, &notes, now))
                .collect(),
        })
    }

    fn shown(&self, message: &Stored, all: &[Stored], notes: &Notes, now: u64) -> ChatMessage {
        let waits = notes.unreadable || notes.waits(&message.content.request_id);
        let goes_on =
            (waits || message.expires_at > now) && message.content.require_text_or_file().is_ok();
        let state = if message.incoming {
            MessageState::Received
        } else if message.arrived_at.is_some() {
            MessageState::Arrived
        } else if goes_on && (self.current || self.on_hold) {
            MessageState::Waiting
        } else if goes_on && self.blocked {
            MessageState::Held
        } else {
            MessageState::Ended
        };
        let answers = message.content.reply_to.as_ref().map(|reply| {
            // `own` counts from whoever answers.
            let incoming = message.incoming == reply.own;
            let name = &reply.request_id;
            let mut named = all
                .iter()
                .filter(|other| other.incoming == incoming && other.content.request_id == *name);
            // A friend's Home can give other words the same name, also after the first ones
            // were deleted. Nobody knows then which were meant, so none are shown.
            let unsure = notes.is_any_deleted(&self.conversation_id, name, incoming);
            let answered = named.next().filter(|_| !unsure && named.next().is_none());
            AnsweredMessage {
                own: !incoming,
                message_id: answered.map(|other| other.message_id.clone()),
                text: answered.map(|other| excerpt(&other.content.shown_text())),
            }
        });
        ChatMessage {
            message_id: message.message_id.clone(),
            state,
            text: if message.content.files.is_empty() {
                message.content.shown_text()
            } else {
                message.content.text.clone()
            },
            at: message.at,
            written_at: message.content.written_at.filter(|_| message.incoming),
            // The friend's Home dates its receipt. A clock that is ahead or
            // behind does not put the arrival before the writing.
            arrived_at: if message.incoming {
                let arrived_at = message.arrived_at.unwrap_or(message.recorded_at);
                message.content.written_at.map(|_| arrived_at)
            } else {
                message.arrived_at.map(|at| at.max(message.created_at))
            },
            waits_for: (state == MessageState::Waiting).then(|| {
                if notes.needs_newer_home(&message.content.request_id) {
                    WaitsFor::NewerHome
                } else {
                    WaitsFor::FriendsHome
                }
            }),
            answers,
            files: message.content.files.iter().map(ChatFile::of).collect(),
            request_id: message.content.request_id.clone(),
            issue: (state == MessageState::Waiting)
                .then(|| {
                    let tried = || self.service.delivery_issue(&message.envelope);
                    notes.issue().or_else(tried)
                })
                .flatten(),
        }
    }

    /// Every message of this chat with these words, the newest first. Nothing
    /// outside this chat is looked at, and the words are kept nowhere.
    pub(crate) fn search(&self, words: &str) -> Result<FoundMessages, DirectApiError> {
        let wanted = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let wanted = wanted.to_lowercase();
        if wanted.is_empty() || wanted.len() > 200 {
            return Err(DirectApiError::InvalidRequest);
        }
        let all = self
            .stored(&self.store.notes_or_none())
            .map_err(|_| DirectApiError::Internal)?;
        let mut found: Vec<FoundMessage> = all
            .iter()
            .rev()
            .filter_map(|message| {
                let text = found_in(&message.content.text, &wanted).or_else(|| {
                    let mut files = message.content.files.iter();
                    files.find_map(|file| found_in(&file.shown_name(), &wanted))
                })?;
                Some(FoundMessage {
                    message_id: message.message_id.clone(),
                    own: !message.incoming,
                    at: message.at,
                    text,
                })
            })
            .collect();
        let count = found.len();
        found.truncate(MAX_FOUND);
        Ok(FoundMessages {
            count,
            messages: found,
        })
    }

    /// The person has read this chat.
    pub(crate) fn mark_read(&self) -> Result<(), DirectApiError> {
        self.store
            .note_read(&self.conversation_id)
            .map_err(|_| DirectApiError::Internal)
    }

    /// The person has these messages of the friend in front of them. What came
    /// since stays unread, and so does everything that they marked, unless they
    /// `opened` the chat again after that. A mark goes too when its message is not
    /// here, since it left to make room. Nobody could read it.
    #[cfg(unix)]
    pub(crate) fn mark_seen(
        &self,
        seen: &BTreeSet<&str>,
        opened: bool,
    ) -> Result<(), DirectApiError> {
        // None comes in meanwhile: its mark would look like one without a message.
        let lock = self.store.mutation_lock();
        let _guard = lock.lock().map_err(|_| DirectApiError::Internal)?;
        let all = self
            .stored(&Notes::default())
            .map_err(|_| DirectApiError::Internal)?;
        let friends = all.iter().filter(|message| message.incoming);
        let here: BTreeSet<&str> = friends.map(|it| &*it.content.request_id).collect();
        let marked = self.store.note(|notes| {
            let Some(unread) = notes.unread.get_mut(&self.conversation_id) else {
                return;
            };
            if unread.kept && !opened {
                return;
            }
            unread.kept = false;
            unread
                .messages
                .retain(|id| here.contains(id.as_str()) && !seen.contains(id.as_str()));
            if unread.messages.is_empty() {
                notes.unread.remove(&self.conversation_id);
            }
        });
        marked.map_err(|_| DirectApiError::Internal)
    }

    /// Everything of the friend from this message on counts as unread, until
    /// the person opens the chat again.
    pub(crate) fn mark_unread_from(&self, message_id: &str) -> Result<(), DirectApiError> {
        let all = self
            .stored(&self.store.notes_or_none())
            .map_err(|_| DirectApiError::Internal)?;
        let place = all
            .iter()
            .position(|message| message.message_id == message_id)
            .ok_or(DirectApiError::InvalidRequest)?;
        let messages: Vec<String> = all[place..]
            .iter()
            .filter(|message| message.incoming)
            .map(|message| message.content.request_id.clone())
            .collect();
        if messages.is_empty() {
            return Err(DirectApiError::InvalidRequest);
        }
        self.store
            .note(|notes| {
                let unread = notes
                    .unread
                    .entry(self.conversation_id.clone())
                    .or_default();
                unread.messages = messages;
                unread.kept = true;
            })
            .map_err(|_| DirectApiError::Internal)
    }

    /// Deletes one message from this Home, with its files. The friend keeps
    /// theirs. One that still waits is not delivered any more.
    pub(crate) fn delete(&self, message_id: &str) -> Result<(), DirectApiError> {
        self.delete_message(message_id)
            .map_err(|_| DirectApiError::Internal)?
            .then_some(())
            .ok_or(DirectApiError::InvalidRequest)
    }

    fn delete_message(&self, message_id: &str) -> anyhow::Result<bool> {
        // Under the lock of the store from the first look on: a message that comes in
        // meanwhile stands before the note or after it, and keeps its unread mark.
        let deleted = self.store.mutate(|state| {
            let before = self.store.notes()?;
            let mut found = None;
            let mut theirs = Vec::new();
            for entry in &state.messages {
                let (_, message) = stored_message(entry)?;
                if message.conversation_id != self.conversation_id {
                    continue;
                }
                let content = DirectMessageContent::of(&message)?;
                if message.message_id == message_id {
                    found = Some((entry.incoming, content));
                } else if entry.incoming
                    && !before.is_deleted(&self.conversation_id, &content, true)
                {
                    theirs.push(content);
                }
            }
            let Some((incoming, content)) = found else {
                return Ok(None);
            };
            let notes = self.note_deleted(incoming, &content, &theirs)?;
            // All that the notes call deleted: Home may have signed this message again
            // meanwhile, and an earlier deletion may have stopped after its note.
            let mut kept = Vec::with_capacity(state.messages.len());
            let mut gone = Vec::new();
            for entry in state.messages.drain(..) {
                let (hash, message) = stored_message(&entry)?;
                let content = DirectMessageContent::of(&message)?;
                let conversation = message.conversation_id;
                if notes.is_deleted(&conversation, &content, entry.incoming) {
                    gone.push((hash, conversation, entry.incoming, content.files));
                } else {
                    kept.push(entry);
                }
            }
            state.messages = kept;
            state.receipts.retain(|receipt| {
                let hash = &receipt.message_envelope_sha256;
                !gone.iter().any(|(of, ..)| of == hash)
            });
            Ok(Some(gone))
        })?;
        let Some(gone) = deleted else {
            return Ok(false);
        };
        for (_, conversation, incoming, files) in &gone {
            let whose = if *incoming {
                Whose::Friends
            } else {
                Whose::Own
            };
            self.store.remove_unnamed(conversation, whose, files)?;
        }
        Ok(true)
    }

    /// The note comes before the message goes. If Home stops after it, the message
    /// stays hidden and is not delivered or taken again.
    fn note_deleted(
        &self,
        incoming: bool,
        content: &DirectMessageContent,
        theirs: &[DirectMessageContent],
    ) -> anyhow::Result<Notes> {
        let name = &content.request_id;
        // Other words of the friend under the same name stay, and stay unread.
        let name_stays = theirs
            .iter()
            .any(|other| other.request_id == *name && !other.says_the_same(content));
        let said = match incoming {
            true => marks_of(content),
            false => Vec::new(),
        };
        self.store.note(|notes| {
            if !incoming {
                notes.waiting.retain(|note| note.request_id != *name);
                notes.plain_answers.retain(|note| note.request_id != *name);
            } else if let Some(unread) = notes.unread.get_mut(&self.conversation_id) {
                unread.messages.retain(|id| name_stays || id != name);
            }
            notes.deleted.push_back(Deleted {
                conversation_id: self.conversation_id.clone(),
                request_id: name.clone(),
                incoming,
                said,
            });
            notes.clone()
        })
    }

    /// A file of a message in this chat, to read part by part.
    pub(crate) fn open_file(
        &self,
        message_id: &str,
        file_id: &str,
    ) -> Result<OpenChatFile, DirectApiError> {
        let all = self
            .stored(&self.store.notes_or_none())
            .map_err(|_| DirectApiError::Internal)?;
        let (incoming, file) = all
            .into_iter()
            .filter(|message| message.message_id == message_id)
            .find_map(|message| {
                let mut files = message.content.files.into_iter();
                let file = files.find(|file| file.id == file_id)?;
                Some((message.incoming, file))
            })
            .ok_or(DirectApiError::InvalidRequest)?;
        let whose = if incoming { Whose::Friends } else { Whose::Own };
        let media_type = self
            .store
            .whole_file(&self.conversation_id, whose, &file)
            .map_err(|_| DirectApiError::Internal)?
            .ok_or(DirectApiError::InvalidRequest)?;
        Ok(OpenChatFile {
            store: self.store.clone(),
            conversation_id: self.conversation_id.clone(),
            whose,
            file,
            media_type,
        })
    }

    /// Starts to keep a file that the person puts into this chat.
    pub(crate) fn begin_file(
        &self,
        name: &str,
        now: u64,
    ) -> Result<super::files::OwnFile, DirectApiError> {
        if !self.current {
            return Err(DirectApiError::ForbiddenConversation);
        }
        self.store
            .begin_own_file(&self.conversation_id, name, now)
            .map_err(|_| DirectApiError::Internal)
    }
}

impl ChatFile {
    pub(crate) fn of(file: &DirectFile) -> Self {
        Self {
            id: file.id.clone(),
            name: file.shown_name(),
            size: file.size,
            photo: file.is_photo(),
            media_type: file.media_type.clone(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct OpenChatFile {
    store: DirectMessageStore,
    conversation_id: String,
    whose: Whose,
    pub(crate) file: DirectFile,
    /// The kind that this Home told from the bytes.
    pub(crate) media_type: String,
}

impl OpenChatFile {
    pub(crate) fn parts(&self) -> u32 {
        super::files::parts_of(self.file.size)
    }

    pub(crate) fn read(&self, index: u32) -> anyhow::Result<Vec<u8>> {
        self.store
            .read_part(&self.conversation_id, self.whose, &self.file, index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_shows_the_words_around_the_place() {
        assert_eq!(
            found_in("See you at the lake", "the lake"),
            Some("See you at the lake".to_string())
        );
        assert_eq!(
            found_in("SEE\n YOU", "see you"),
            Some("SEE YOU".to_string())
        );
        assert_eq!(found_in("See you", "tomorrow"), None);
        let long = format!("{} İstanbul Größe {}", "a ".repeat(200), "b ".repeat(200));
        let around = found_in(&long, "größe").unwrap();
        assert!(around.starts_with('…') && around.ends_with('…'), "{around}");
        assert!(around.contains("Größe"), "{around}");
        assert!(around.chars().count() <= EXCERPT_CHARS + 2);
    }
}
