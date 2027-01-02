//! Messages that wait until they arrive.
//!
//! A message that a person sent is delivered however long the friend's Home is
//! off. Home tries again by itself, also when nobody is signed in: the person
//! gave the order when they sent it (`notes::Waiting`). It ends when the
//! friend's Home has signed for the message, when the person deletes it, or
//! when the contact is removed. The passkey rule for receiving holds here too.
//!
//! A signed envelope lives one day. Before it runs out Home signs the same
//! message again, with the time at which it was written, and the friend's Home
//! recognises it by its request id.

use super::content::DirectFile;
use super::files::{parts_of, Whose};
use super::receive::{AbleQuestion, FileAnswer, FilePart, ABLE_OP, FILE_PART_OP};
use super::*;
use crate::carrier::peer_answered_no;
use std::time::{Duration, Instant};

/// The first wait after a failed try. It doubles up to the longest one, so two
/// Homes that are on together for five minutes find each other.
const FIRST_PAUSE: Duration = Duration::from_secs(15);
const LONGEST_PAUSE: Duration = Duration::from_secs(5 * 60);
/// The longest for words alone. They are small, and somebody may be waiting.
const LONGEST_FOR_WORDS: Duration = Duration::from_secs(60);
/// How often Home looks into notes in which nothing waits.
const LOOK_PAUSE: Duration = Duration::from_secs(60);
/// Conversations that one pass starts. The others follow in the next one.
const STARTS_PER_PASS: usize = 8;
/// An envelope with less time left than this is signed again before it goes.
const SIGN_AGAIN_SECS: u64 = 10 * 60;
/// How long the answer that a Home takes the newer form is believed.
const ABLE_FOR: Duration = Duration::from_secs(60 * 60);
const FILE_TRIES: u32 = 3;

#[derive(Default)]
pub(super) struct Schedule {
    pub(super) conversations: BTreeMap<String, Turn>,
    /// Homes that take the newer form, by device, and until when that counts.
    able: BTreeMap<String, Instant>,
    /// When to look into the notes of each Profile again.
    look_again: BTreeMap<String, Instant>,
}

#[derive(Default)]
pub(super) struct Turn {
    running: bool,
    failures: u32,
    pub(super) next: Option<Instant>,
}

/// What a waiting message waits for, for whoever shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WaitsFor {
    FriendsHome,
    NewerHome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Arrived,
    /// It arrived before, was deleted, or the contact was removed.
    NothingToDo,
    /// Nothing that the friend's Home can take now, but the next one may go.
    NeedsNewerHome,
    /// Not reached or refused. The rest of the conversation waits too, so
    /// messages arrive in the order in which they were written.
    Later,
}

/// What a person puts to a message beside the words.
#[derive(Default)]
pub(crate) struct DirectExtras<'a> {
    /// The message that this one answers, by the id that Chat shows.
    pub(crate) reply_to: Option<&'a str>,
    /// Files that were kept for this conversation (`OwnFile`).
    pub(crate) files: &'a [String],
}

enum Able {
    Yes,
    No,
    NotReached,
}

fn pause_after(failures: u32) -> Duration {
    FIRST_PAUSE
        .saturating_mul(2u32.saturating_pow(failures.saturating_sub(1)))
        .min(LONGEST_PAUSE)
}

/// The second that a new message is signed with. Released Homes sort by it. A
/// clock that was put back a little, as computers do by themselves, gives no
/// earlier one than this person's last message has, as far ahead as every Home
/// takes. This Home's own order does not ask for it.
pub(super) fn second_for_older_homes(
    state: &DirectMessageState,
    conversation: &str,
    now: u64,
) -> anyhow::Result<u64> {
    let near = now..=now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS);
    for entry in state.messages.iter().rev().filter(|entry| !entry.incoming) {
        let (_, last) = stored_message(entry)?;
        if last.conversation_id == conversation {
            let last = Some(last.created_at).filter(|at| near.contains(at));
            return Ok(last.unwrap_or(now));
        }
    }
    Ok(now)
}

impl CollaborationDirectMessageService {
    fn schedule(&self) -> std::sync::MutexGuard<'_, Schedule> {
        self.inner
            .waiting
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// The friend's Home just spoke to this one, so it is on: what waits for it
    /// goes in the next pass.
    pub(crate) fn heard_from(&self, conversation: &str) {
        let mut schedule = self.schedule();
        if let Some(turn) = schedule.conversations.get_mut(conversation) {
            turn.failures = 0;
            turn.next = None;
            schedule.look_again.clear();
        }
    }

    /// Words wait in this conversation: the next try is not far.
    pub(super) fn words_wait(&self, conversation: &str) {
        let soon = Instant::now() + LONGEST_FOR_WORDS;
        let mut schedule = self.schedule();
        if let Some(turn) = schedule.conversations.get_mut(conversation) {
            if turn.next.is_some_and(|next| next > soon) {
                turn.next = Some(soon);
                schedule.look_again.clear();
            }
        }
    }

    /// Starts one try for each conversation whose turn it is. A transfer can
    /// take minutes, so nothing waits for it here.
    pub(crate) fn deliver_waiting(&self, now: u64) {
        self.retry_reads(now);
        for (context, conversation) in self.due_conversations(now) {
            let service = self.clone();
            tokio::spawn(async move {
                service
                    .deliver_conversation(&context, &conversation, now)
                    .await;
            });
        }
    }

    /// The same, for one conversation at a time, until all had their turn.
    #[cfg(all(test, unix))]
    pub(crate) async fn deliver_waiting_to_the_end(&self, now: u64) {
        for (context, conversation) in self.due_conversations(now) {
            self.deliver_conversation(&context, &conversation, now)
                .await;
        }
    }

    #[cfg(all(test, unix))]
    pub(super) fn is_delivering(&self, conversation: &str) -> bool {
        let schedule = self.schedule();
        let turn = schedule.conversations.get(conversation);
        turn.is_some_and(|turn| turn.running)
    }

    /// Marks each conversation it returns as running.
    fn due_conversations(&self, now: u64) -> Vec<(DirectContext, String)> {
        let profiles: Vec<String> = match self.inner.contexts.lock() {
            Ok(contexts) => contexts.keys().cloned().collect(),
            Err(_) => return Vec::new(),
        };
        let mut due = Vec::new();
        for profile in profiles {
            let look = Instant::now();
            {
                let mut schedule = self.schedule();
                let again = schedule.look_again.get(&profile);
                if again.is_some_and(|again| look < *again) {
                    continue;
                }
                // Set before the notes are read: a message that is added
                // meanwhile takes it away again.
                schedule
                    .look_again
                    .insert(profile.clone(), look + LOOK_PAUSE);
            }
            let Ok(context) = self.context(&profile, now) else {
                continue;
            };
            let Ok(notes) = context.message_store.notes() else {
                continue;
            };
            let conversations: BTreeSet<_> = notes
                .waiting
                .into_iter()
                .map(|note| note.conversation_id)
                .collect();
            let mut schedule = self.schedule();
            let mut next_look = look + LOOK_PAUSE;
            for conversation in conversations {
                let turn = schedule
                    .conversations
                    .entry(conversation.clone())
                    .or_default();
                if turn.running {
                    next_look = next_look.min(look + FIRST_PAUSE);
                } else if let Some(next) = turn.next.filter(|next| *next > look) {
                    next_look = next_look.min(next);
                } else if due.len() == STARTS_PER_PASS {
                    next_look = look;
                } else {
                    turn.running = true;
                    due.push((context.clone(), conversation));
                    next_look = next_look.min(look + FIRST_PAUSE);
                }
            }
            if schedule.look_again.contains_key(&profile) {
                schedule.look_again.insert(profile, next_look);
            }
        }
        due
    }

    /// Keeps what the person wrote, with the order to deliver it, and tries at
    /// once. `Pending` says that this Home has it and goes on trying.
    pub(super) async fn send_with_context(
        &self,
        context: &DirectContext,
        intent: DirectSendIntent<'_>,
        extras: DirectExtras<'_>,
    ) -> Result<DirectDeliveryStatus, DirectApiError> {
        let store = &context.message_store;
        let conversation = intent.conversation_id;
        let contact = context
            .contact_store
            .snapshot()
            .map_err(|_| DirectApiError::Internal)?
            .contacts()
            .iter()
            .find(|contact| contact.conversation_id() == conversation)
            .cloned()
            .ok_or(DirectApiError::ForbiddenConversation)?;
        if intent.retry_existing {
            let sent = store
                .sent_message(intent.request_id)
                .map_err(|_| DirectApiError::Internal)?;
            let waits = store
                .notes()
                .map_err(|_| DirectApiError::Internal)?
                .waits(intent.request_id);
            if let Some(sent) = sent.filter(|sent| waits && sent.expires_at <= intent.now) {
                store
                    .confirm()
                    .and_then(|()| store.confirm_own_files(conversation, &sent.content.files))
                    .map_err(|_| DirectApiError::Internal)?;
                self.heard_from(conversation);
                self.deliver_soon(context.clone(), conversation.to_string(), intent.now);
                return Ok(DirectDeliveryStatus::Pending);
            }
        }
        let mut content = DirectMessageContent {
            request_id: intent.request_id.to_string(),
            text: intent.text.to_string(),
            ..DirectMessageContent::default()
        };
        if let Some(message_id) = extras.reply_to {
            let answered = store
                .reply_to(conversation, message_id)
                .map_err(|_| DirectApiError::Internal)?;
            content.reply_to = Some(answered.ok_or(DirectApiError::InvalidRequest)?);
        }
        for id in extras.files {
            let file = store
                .own_file(conversation, id)
                .map_err(|_| DirectApiError::InvalidRequest)?;
            content.files.push(file);
        }
        content
            .check()
            .map_err(|_| DirectApiError::InvalidRequest)?;
        let recipient = contact.remote_profile_did();
        let bytes = store.claim_outgoing_intent(
            DirectMessageIntent {
                request_id: intent.request_id,
                conversation_id: conversation,
                recipient_profile_did: recipient,
                text: intent.text,
            },
            intent.retry_existing,
            intent.now,
            |at| {
                prepare_direct_content(
                    &self.inner.signing_key,
                    &self.inner.network,
                    &context.profile,
                    (conversation, recipient),
                    &content,
                    at,
                )
            },
        )?;
        let envelope: SignedCollaborationMessage =
            serde_json::from_slice(&bytes).map_err(|_| DirectApiError::Internal)?;
        let claimed =
            DirectMessageContent::of(&envelope.payload).map_err(|_| DirectApiError::Internal)?;
        if !intent.retry_existing && !claimed.says_the_same(&content) {
            return Err(DirectApiError::IntentConflict);
        }
        let hash = collaboration_message_envelope_sha256(&bytes);
        if !store
            .has_receipt(&hash)
            .map_err(|_| DirectApiError::Internal)?
        {
            store
                .confirm_own_files(conversation, &claimed.files)
                .map_err(|_| DirectApiError::Internal)?;
            store
                .note_waiting(notes::Waiting {
                    request_id: intent.request_id.to_string(),
                    conversation_id: conversation.to_string(),
                    written_at: envelope.payload.created_at.max(intent.now),
                    needs_newer_home: false,
                    behind: None,
                })
                .map_err(|_| DirectApiError::Internal)?;
            self.schedule().look_again.clear();
            self.heard_from(conversation);
        }
        // What was written before goes first, so nothing overtakes it.
        let notes = store.notes().map_err(|_| DirectApiError::Internal)?;
        let earlier_ones_wait = notes.waiting.iter().any(|note| {
            note.conversation_id == conversation && note.request_id != intent.request_id
        });
        if claimed.needs_newer_home() || earlier_ones_wait {
            self.deliver_soon(context.clone(), conversation.to_string(), intent.now);
            return Ok(DirectDeliveryStatus::Pending);
        }
        self.deliver(
            context,
            &bytes,
            contact.remote_presence_device_did(),
            intent.now,
        )
        .await
        .or_else(|error| {
            tracing::debug!(%error, "a message waits after its first try");
            Ok(DirectDeliveryStatus::Pending)
        })
    }

    /// Delivers one conversation now, unless a try is running.
    pub(super) fn deliver_soon(&self, context: DirectContext, conversation: String, now: u64) {
        {
            let mut schedule = self.schedule();
            let turn = schedule
                .conversations
                .entry(conversation.clone())
                .or_default();
            if turn.running {
                // The running try reads the notes again before it ends.
                return;
            }
            turn.running = true;
        }
        let service = self.clone();
        tokio::spawn(async move {
            service
                .deliver_conversation(&context, &conversation, now)
                .await;
        });
    }

    async fn deliver_conversation(&self, context: &DirectContext, conversation: &str, now: u64) {
        // The mark goes away also when this try is dropped in the middle.
        struct Running<'a>(&'a CollaborationDirectMessageService, &'a str);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                if let Some(turn) = self.0.schedule().conversations.get_mut(self.1) {
                    turn.running = false;
                }
            }
        }
        let running = Running(self, conversation);
        let result = self.deliver_in_order(context, conversation, now).await;
        if let Err(error) = &result {
            tracing::debug!(%error, "a waiting message was not delivered");
        }
        let settled = matches!(result, Ok(true));
        {
            let mut schedule = self.schedule();
            let turn = schedule
                .conversations
                .entry(conversation.to_string())
                .or_default();
            if settled {
                turn.failures = 0;
                turn.next = None;
            } else {
                turn.failures = turn.failures.saturating_add(1);
                turn.next = Some(Instant::now() + pause_after(turn.failures));
            }
        }
        drop(running);
    }

    /// `true` when nothing waits in this conversation any more.
    async fn deliver_in_order(
        &self,
        context: &DirectContext,
        conversation: &str,
        now: u64,
    ) -> anyhow::Result<bool> {
        let started = Instant::now();
        let mut tried = BTreeSet::new();
        let mut held_back = false;
        loop {
            // Read again each time: the person can add and delete meanwhile.
            let mut waiting = context.message_store.notes()?.waiting;
            waiting.retain(|note| {
                note.conversation_id == conversation && !tried.contains(&note.request_id)
            });
            let Some((note, later)) = waiting.split_first() else {
                break;
            };
            let clock = || now.saturating_add(started.elapsed().as_secs());
            self.revalidate_context(context, clock())?;
            tried.insert(note.request_id.clone());
            match self
                .deliver_one(context, note, (&tried, later), clock)
                .await?
            {
                Outcome::Arrived | Outcome::NothingToDo => {}
                Outcome::NeedsNewerHome => held_back = true,
                Outcome::Later => return Ok(false),
            }
        }
        Ok(!held_back)
    }

    async fn deliver_one(
        &self,
        context: &DirectContext,
        note: &notes::Waiting,
        (tried, later): (&BTreeSet<String>, &[notes::Waiting]),
        clock: impl Fn() -> u64,
    ) -> anyhow::Result<Outcome> {
        let store = &context.message_store;
        let contacts = context.contact_store.snapshot()?;
        let Some(contact) = contacts
            .contacts()
            .iter()
            .find(|contact| contact.conversation_id() == note.conversation_id)
        else {
            // A block ends one day, and then the message goes on.
            let mut withheld = contacts.withheld().iter();
            if withheld.any(|contact| contact.conversation_id() == note.conversation_id) {
                return Ok(Outcome::Later);
            }
            let mut removed = contacts.removed().iter();
            if removed.any(|contact| contact.conversation_id() == note.conversation_id) {
                store.note_arrived(&note.request_id)?;
                return Ok(Outcome::NothingToDo);
            }
            return Ok(Outcome::Later);
        };
        let mut sent = {
            // A send writes the order first. Wait for it to finish before
            // discarding an order that a stop left without its message.
            let lock = store.mutation_lock();
            let _guard = lock
                .lock()
                .map_err(|_| anyhow::anyhow!("direct message mutation lock is poisoned"))?;
            if !store.notes()?.waiting.iter().any(|current| {
                current.request_id == note.request_id
                    && current.conversation_id == note.conversation_id
            }) {
                return Ok(Outcome::NothingToDo);
            }
            let sent = store.sent_message(&note.request_id)?;
            let Some(sent) = sent.filter(|sent| sent.arrived_at.is_none()) else {
                store.note_arrived(&note.request_id)?;
                return Ok(Outcome::NothingToDo);
            };
            sent
        };
        // Older Homes queued blank messages. Keep the history and let the next one go.
        if sent.content.require_text_or_file().is_err() {
            store.note_arrived(&note.request_id)?;
            return Ok(Outcome::NothingToDo);
        }
        let device = contact.remote_presence_device_did().to_string();
        let friend = contact.remote_profile_did().to_string();
        let runs_out = |sent: &SentMessage| sent.expires_at <= clock() + SIGN_AGAIN_SECS;
        // A Home shows messages by the time of their envelopes. So a new envelope
        // stands before those of messages that were written later and keep theirs,
        // with a second of its own for each that waits, and never before its writing.
        let sign_at = || {
            let now = clock();
            let keeps = |at: u64| at + DIRECT_MESSAGE_TTL_SECS > now + SIGN_AGAIN_SECS;
            (1..)
                .zip(later)
                .filter(|(_, later)| keeps(later.written_at))
                .map(|(seconds, later)| later.written_at.saturating_sub(seconds))
                .fold(now.saturating_sub(later.len() as u64), u64::min)
                .max(note.written_at.min(now + MAX_COLLABORATION_CLOCK_SKEW_SECS))
        };
        let mut again = false;
        if sent.content.needs_newer_home() || runs_out(&sent) {
            match self.takes_newer_form(context, &friend, &device).await {
                Able::NotReached => return Ok(Outcome::Later),
                Able::No if !sent.content.files.is_empty() => {
                    store.note_newer_home(&note.request_id, true)?;
                    return Ok(Outcome::NeedsNewerHome);
                }
                Able::No => {
                    // An older Home gets the words, and shows them as new.
                    again = sent.content.needs_newer_home();
                    if let Some(answers) = sent.content.reply_to.take() {
                        store.note_plain_answer(&note.request_id, answers)?;
                    }
                    sent.content.written_at = None;
                    sent.content.place = None;
                }
                Able::Yes => {
                    if note.needs_newer_home {
                        store.note_newer_home(&note.request_id, false)?;
                    }
                    for file in &sent.content.files {
                        if !self
                            .send_file(context, note, (&friend, &device), file)
                            .await?
                        {
                            return Ok(Outcome::Later);
                        }
                    }
                    if runs_out(&sent) {
                        let at = sign_at();
                        let written_at = note.written_at.min(at);
                        sent.content.written_at = Some(written_at);
                        sent.content.place = (note.behind.map(|place| place.min(at)))
                            .filter(|place| *place > written_at);
                    }
                }
            }
            if again || runs_out(&sent) {
                let at = sign_at();
                let envelope = prepare_direct_content(
                    &self.inner.signing_key,
                    &self.inner.network,
                    &context.profile,
                    (&note.conversation_id, &friend),
                    &sent.content,
                    at,
                )?;
                if !store.sign_again(&note.request_id, &envelope, clock(), MAX_DIRECT_MESSAGES)? {
                    // It arrived or was deleted while Home was at it.
                    return Ok(Outcome::NothingToDo);
                }
                sent.envelope = envelope;
                sent.stands_at = sent.content.stands_at(at);
            }
        }
        // Before it goes: the person can delete it here at any moment after that.
        if sent.stands_at > note.written_at {
            store.note_behind(&note.conversation_id, tried, sent.stands_at)?;
        }
        let status = self
            .deliver(context, &sent.envelope, &device, clock())
            .await?;
        Ok(match status {
            DirectDeliveryStatus::ReceiptSettled => Outcome::Arrived,
            DirectDeliveryStatus::Pending => Outcome::Later,
        })
    }

    async fn takes_newer_form(&self, context: &DirectContext, friend: &str, device: &str) -> Able {
        let known = self.schedule().able.get(device).copied();
        if known.is_some_and(|until| Instant::now() < until) {
            return Able::Yes;
        }
        let question = AbleQuestion {
            op: ABLE_OP.to_string(),
            to: friend.to_string(),
            from: context.profile.document().profile_did.clone(),
        };
        match self
            .call_home(friend, device.to_string(), ABLE_OP, &question)
            .await
        {
            Ok(answer) if answer["status"] == "ok" => {
                let until = Instant::now() + ABLE_FOR;
                self.schedule().able.insert(device.to_string(), until);
                Able::Yes
            }
            Ok(_) => Able::NotReached,
            // The answer of a Home that does not know the question. Any other
            // refusal, such as too many calls, says nothing about that.
            Err(error) => {
                let error = error.to_string();
                if peer_answered_no(&error) && error.ends_with(" provider_error") {
                    Able::No
                } else {
                    Able::NotReached
                }
            }
        }
    }

    /// Sends the parts that the friend's Home does not have. `true` once that
    /// Home has the whole file.
    async fn send_file(
        &self,
        context: &DirectContext,
        note: &notes::Waiting,
        (friend, device): (&str, &str),
        file: &DirectFile,
    ) -> anyhow::Result<bool> {
        context
            .message_store
            .confirm_going_out(&note.conversation_id, file)?;
        let parts = parts_of(file.size);
        let mut index = None;
        // Each part once, and a few more for parts that were lost on the way.
        for _ in 0..=parts.saturating_mul(2).saturating_add(FILE_TRIES) {
            let bytes = match index {
                None => String::new(),
                Some(index) => {
                    let (store, conversation, file) = (
                        context.message_store.clone(),
                        note.conversation_id.clone(),
                        file.clone(),
                    );
                    tokio::task::spawn_blocking(move || {
                        store
                            .read_part(&conversation, Whose::Own, &file, index)
                            .map(|bytes| encode(&bytes))
                    })
                    .await??
                }
            };
            let part = FilePart {
                op: FILE_PART_OP.to_string(),
                to: friend.to_string(),
                from: context.profile.document().profile_did.clone(),
                message: note.request_id.clone(),
                file: file.clone(),
                index,
                bytes,
            };
            let Ok(answer) = self
                .call_home(friend, device.to_string(), FILE_PART_OP, &part)
                .await
            else {
                return Ok(false);
            };
            let Ok(answer) = serde_json::from_value::<FileAnswer>(without_transfer(answer)) else {
                return Ok(false);
            };
            if answer.next >= parts {
                return Ok(true);
            }
            index = Some(answer.next);
        }
        Ok(false)
    }
}

/// Home's own note on the call, which is no part of the answer.
fn without_transfer(mut answer: serde_json::Value) -> serde_json::Value {
    if let Some(object) = answer.as_object_mut() {
        object.remove("_runtime_transfer");
    }
    answer
}

/// One message of this person, as it lies in the store.
pub(super) struct SentMessage {
    pub(super) envelope: Vec<u8>,
    pub(super) content: DirectMessageContent,
    pub(super) expires_at: u64,
    /// The time in the signed receipt of the friend's Home.
    pub(super) arrived_at: Option<u64>,
    /// Where the friend's Home shows it.
    stands_at: u64,
}

impl DirectMessageStore {
    pub(super) fn sent_message(&self, request_id: &str) -> anyhow::Result<Option<SentMessage>> {
        let Some(state) = self.load()? else {
            return Ok(None);
        };
        for entry in state.messages.iter().filter(|entry| !entry.incoming) {
            let (hash, message) = stored_message(entry)?;
            let content = DirectMessageContent::of(&message)?;
            if content.request_id != request_id {
                continue;
            }
            return Ok(Some(SentMessage {
                envelope: decode(&entry.envelope, "direct message")?,
                stands_at: content.stands_at(message.created_at),
                content,
                expires_at: message.expires_at,
                arrived_at: receipt_time(&state.receipts, &hash)?,
            }));
        }
        Ok(None)
    }

    /// Puts the new envelope of a waiting message in the place of the old one.
    /// `false` when it has arrived, was deleted or is gone.
    pub(super) fn sign_again(
        &self,
        request_id: &str,
        envelope: &[u8],
        now: u64,
        max_messages: usize,
    ) -> anyhow::Result<bool> {
        let message = self.validate_persisted_message(envelope, false)?;
        self.mutate(|state| {
            for index in 0..state.messages.len() {
                let entry = &state.messages[index];
                if entry.incoming || content_of(entry)?.request_id != request_id {
                    continue;
                }
                let hash = stored_message(entry)?.0;
                let arrived = receipt_time(&state.receipts, &hash)?.is_some();
                let conversation = &message.conversation_id;
                if arrived || self.notes()?.is_own_deleted(conversation, request_id) {
                    return Ok(false);
                }
                state.messages[index].envelope = encode(envelope);
                self.prune_for_capacity(
                    state,
                    &message.conversation_id,
                    now,
                    max_messages,
                    MAX_DIRECT_MESSAGE_STATE_BYTES,
                )?;
                return Ok(true);
            }
            Ok(false)
        })
    }
}

/// When the friend's Home signed for this envelope.
pub(super) fn receipt_time(
    receipts: &[StoredReceipt],
    message_hash: &str,
) -> anyhow::Result<Option<u64>> {
    let Some(receipt) = receipts
        .iter()
        .find(|receipt| receipt.message_envelope_sha256 == message_hash)
    else {
        return Ok(None);
    };
    // Loading the store has verified it against its message.
    let receipt: elastos_common::collaboration_protocol::SignedCollaborationAcceptanceReceipt =
        serde_json::from_slice(&decode(&receipt.envelope, "direct receipt")?)
            .context("invalid stored direct receipt")?;
    Ok(Some(receipt.payload.accepted_at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_tries_soon_and_then_every_five_minutes() {
        let seconds: Vec<u64> = (1..=7).map(|n| pause_after(n).as_secs()).collect();
        assert_eq!(seconds, [15, 30, 60, 120, 240, 300, 300]);
        assert_eq!(pause_after(u32::MAX), LONGEST_PAUSE);
    }
}
