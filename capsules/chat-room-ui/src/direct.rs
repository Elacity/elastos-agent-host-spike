use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub(super) const DIRECT_API_BASE: &str = "/api/apps/chat-room/direct";
pub(super) const DELIVERY_DETAILS_ACCEPT: &str =
    "application/json;elastos-direct-delivery-details=1";

/// How many messages of a conversation Home sends by itself, and how many more
/// each "Show earlier messages" asks for.
const MESSAGES_PER_READ: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct DirectUiState {
    pub(super) selected_conversation_id: Option<String>,
    /// Home has said what the selected conversation holds. Until then Chat
    /// does not say that it is empty.
    pub(super) messages_known: bool,
    pub(super) conversations: Vec<DirectConversationView>,
    pub(super) messages: Vec<DirectMessageView>,
    /// How many messages of this window Home has taken. A look that began
    /// before the last of them may lack it, so its answer changes nothing.
    pub(super) taken: u64,
    /// How often the person asked for earlier messages of this conversation.
    pub(super) earlier_reads: usize,
    pub(super) pending_send: Option<PendingDirectSend>,
    pub(super) notice: Option<String>,
    /// The list shows the newest line of every conversation. Home reads all
    /// messages for that, so Chat asks only when it lacks one or somebody's
    /// message waits to be read.
    pub(super) last_lines_known: bool,
}

impl DirectUiState {
    /// The part of the messages request that asks for more than Home sends by
    /// itself; an earlier Home does not know it.
    pub(super) fn earlier_query(&self) -> String {
        match self.earlier_reads {
            0 => String::new(),
            reads => format!("&count={}", MESSAGES_PER_READ * (reads + 1)),
        }
    }

    /// Home sent as many messages as Chat asked for, so it can hold earlier ones.
    pub(super) fn may_have_earlier(&self) -> bool {
        self.messages.len() >= MESSAGES_PER_READ * (self.earlier_reads + 1)
    }

    pub(super) fn clear_messages(&mut self) {
        self.messages.clear();
        self.earlier_reads = 0;
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DirectConversationList {
    pub(super) conversations: Vec<DirectConversationView>,
    #[serde(default)]
    pub(super) community_unread: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DirectConversationView {
    pub(super) conversation_id: String,
    pub(super) display_name: String,
    /// The relationship ended. History stays readable; composing stops.
    #[serde(default)]
    pub(super) removed: bool,
    /// The contact has a new key that nobody here has confirmed yet. Composing
    /// stops as after a removal, so `removed` is set too.
    #[serde(default)]
    pub(super) on_hold: bool,
    /// A message arrived that this person has not opened yet.
    #[serde(default)]
    pub(super) unread: bool,
    #[serde(default)]
    pub(super) last: Option<DirectLastLine>,
}

/// The newest message of a conversation, as its row in the list shows it.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DirectLastLine {
    pub(super) text: String,
    pub(super) created_at: u64,
    pub(super) outgoing: bool,
}

impl DirectConversationView {
    /// Why nobody can write here, or nothing.
    pub(super) fn closed(&self) -> &'static str {
        match (self.on_hold, self.removed) {
            (true, _) => "New key: confirm it in People",
            (false, true) => "Removed contact",
            (false, false) => "",
        }
    }

    /// What stands under the name in the list.
    pub(super) fn line(&self) -> String {
        match &self.last {
            _ if !self.closed().is_empty() => self.closed().into(),
            Some(last) if last.outgoing => format!("You: {}", last.text),
            Some(last) => last.text.clone(),
            None if self.unread => "New message".into(),
            None => "No messages yet".into(),
        }
    }
}

/// Puts a fresh list in place of the old one. A list that came without the
/// newest lines keeps those that Chat has. Somebody new in it makes Chat ask for
/// the lines the next time. So does an unread conversation, until it is read:
/// the list does not say when one more message comes to it.
pub(super) fn take_conversations(
    state: &mut DirectUiState,
    mut fresh: Vec<DirectConversationView>,
    with_last_lines: bool,
) -> bool {
    let mut known = with_last_lines || state.last_lines_known;
    if !with_last_lines {
        for conversation in &mut fresh {
            match selected_conversation(&state.conversations, &conversation.conversation_id) {
                Some(before) => conversation.last = before.last.clone(),
                None => known = false,
            }
        }
    }
    state.last_lines_known = known && !fresh.iter().any(|conversation| conversation.unread);
    let changed = state.conversations != fresh;
    state.conversations = fresh;
    changed
}

/// The open conversation shows its messages, so its line is the last of them.
fn take_last_line(state: &mut DirectUiState) {
    let last = state.messages.last().map(|message| DirectLastLine {
        text: message
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        created_at: message.created_at,
        outgoing: message.direction == DirectMessageDirection::Outgoing,
    });
    let selected = state.selected_conversation_id.clone();
    if let Some(conversation) = state
        .conversations
        .iter_mut()
        .find(|row| Some(&row.conversation_id) == selected.as_ref())
    {
        conversation.last = last;
    }
}

fn note_last_line(state: &mut DirectUiState, conversation_id: &str, text: &str, now: u64) {
    let last = DirectLastLine {
        text: text.split_whitespace().collect::<Vec<_>>().join(" "),
        created_at: now,
        outgoing: true,
    };
    if let Some(conversation) = state
        .conversations
        .iter_mut()
        .find(|row| row.conversation_id == conversation_id)
    {
        conversation.last = Some(last);
    }
}

/// People first, the one somebody wrote to last on top. Whoever has not
/// written yet follows by name, and a relationship that ended comes last.
pub(super) fn in_list_order(
    conversations: &[DirectConversationView],
) -> Vec<&DirectConversationView> {
    let mut rows: Vec<_> = conversations.iter().collect();
    rows.sort_by_key(|row| {
        let newest = row.last.as_ref().map_or(0, |last| last.created_at);
        (
            row.removed,
            std::cmp::Reverse(newest),
            row.display_name.to_lowercase(),
        )
    });
    rows
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DirectMessageList {
    pub(super) conversation_id: String,
    pub(super) messages: Vec<DirectMessageView>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DirectMessageView {
    pub(super) message_id: String,
    #[serde(default)]
    pub(super) request_id: Option<String>,
    pub(super) direction: DirectMessageDirection,
    pub(super) text: String,
    pub(super) created_at: u64,
    pub(super) delivery_state: DirectDeliveryState,
    #[serde(default)]
    pub(super) delivery_issue: Option<DirectDeliveryIssue>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum DirectDeliveryIssue {
    PeerUnreachable,
    SystemDnsUnavailable,
    ReceiptWaitPassed,
}

impl DirectDeliveryIssue {
    fn detail(self) -> &'static str {
        match self {
            // Home says this for a refusal too: after a Recovery Kit was
            // restored on another computer, contacts answer only that one.
            Self::PeerUnreachable => {
                " Check that both Homes are on and connected. If your Profile is now on another computer, send from there."
            }
            Self::SystemDnsUnavailable => " Check your connection.",
            Self::ReceiptWaitPassed => " Your Home did not receive a delivery receipt in time.",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum DirectMessageDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum DirectDeliveryState {
    Received,
    Pending,
    ReceiptSettled,
    /// Terminal: the envelope's TTL passed with no receipt and the Runtime has
    /// stopped retrying. "Sending" would be a lie here.
    Expired,
}

impl DirectDeliveryState {
    /// The state a message line shows instead of its time; settled and
    /// received messages show their time.
    pub(super) fn label(self) -> Option<&'static str> {
        match self {
            Self::Pending => Some("Sending"),
            Self::Expired => Some("Expired"),
            Self::Received | Self::ReceiptSettled => None,
        }
    }
}

/// A removed contact ends delivery at once. Chat shows that ended state and
/// offers no Retry, even if a poll still says the message is pending.
pub(super) fn shown_delivery_state(
    removed: bool,
    state: DirectDeliveryState,
) -> DirectDeliveryState {
    match (removed, state) {
        (true, DirectDeliveryState::Pending) => DirectDeliveryState::Expired,
        _ => state,
    }
}

pub(super) fn retry_offered(removed: bool, state: DirectDeliveryState) -> bool {
    !removed
        && matches!(
            state,
            DirectDeliveryState::Pending | DirectDeliveryState::Expired
        )
}

#[derive(Debug, Serialize)]
pub(super) struct DirectSendInput<'a> {
    pub(super) request_id: &'a str,
    pub(super) conversation_id: &'a str,
    pub(super) text: &'a str,
    pub(super) retry_existing: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DirectSendFailure {
    #[serde(skip)]
    pub(super) status: u16,
    #[serde(default)]
    pub(super) code: Option<String>,
}

pub(super) fn terminal_retry_detail(code: Option<&str>) -> Option<&'static str> {
    match code {
        Some("retry_expired") => Some("The 24-hour delivery window ended. Delivery is unconfirmed. Send again creates a new message."),
        Some("retry_unavailable") => Some("The original message is unavailable to retry. Delivery is unconfirmed. Send again creates a new message."),
        _ => None,
    }
}

/// How long an outgoing direct message stays "Sending" before Chat explains
/// it. The Runtime retries pending envelopes every 15 seconds, up to four per
/// pass (`DIRECT_SYNC_CADENCE_SECS`, `retry_pending`), so after a minute the
/// first automatic retries have already failed.
pub(super) const PENDING_NOTE_AFTER_MS: f64 = 60_000.0;

/// Remembers when this Chat session first saw each outgoing message pending,
/// on the browser's monotonic clock; the Runtime's `created_at` comes from
/// another clock and is not compared with it. A message that is no longer
/// pending is forgotten. Other conversations' entries are kept.
pub(super) fn track_pending_since(
    seen: &mut BTreeMap<String, f64>,
    messages: &[DirectMessageView],
    now_ms: f64,
) {
    for message in messages {
        if message.direction == DirectMessageDirection::Outgoing
            && message.delivery_state == DirectDeliveryState::Pending
        {
            seen.entry(message.message_id.clone()).or_insert(now_ms);
        } else {
            seen.remove(&message.message_id);
        }
    }
}

/// Milliseconds until a message first seen pending at `seen_at_ms` gets its
/// note; zero once it is due.
pub(super) fn pending_note_wait_ms(seen_at_ms: f64, now_ms: f64) -> f64 {
    (seen_at_ms + PENDING_NOTE_AFTER_MS - now_ms).max(0.0)
}

/// The note under a pending outgoing direct message: once it is due, or after
/// a manual Retry (with when it ran). The Runtime retries only while this
/// person is signed in, and only messages to a current contact
/// (`retry_pending`), so a removed conversation gets no retry claim. Chat
/// cannot know whether the peer stored the message and only the receipt is
/// missing, or why a peer is unreachable.
pub(super) fn pending_delivery_note(
    due: bool,
    contact_current: bool,
    retried_at: Option<&str>,
    issue: Option<DirectDeliveryIssue>,
) -> Option<String> {
    if !due && retried_at.is_none() {
        return None;
    }
    let mut note = String::from("Delivery unconfirmed.");
    if let Some(issue) = issue {
        note.push_str(issue.detail());
    }
    if contact_current {
        note.push_str(" Your Home keeps trying while you are signed in, for up to 24 hours.");
    }
    if let Some(time) = retried_at {
        note.push_str(&format!(" Tried again at {time}."));
    }
    Some(note)
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum DirectSendStatus {
    Pending,
    ReceiptSettled,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DirectSendResponse {
    pub(super) status: DirectSendStatus,
}

pub(super) fn valid_direct_send_response(http_status: u16, status: DirectSendStatus) -> bool {
    matches!(
        (http_status, status),
        (200, DirectSendStatus::ReceiptSettled) | (202, DirectSendStatus::Pending)
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingDirectSend {
    pub(super) request_id: String,
    pub(super) conversation_id: String,
    pub(super) text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestedConversationDecision {
    Available,
    Unavailable,
    TemporarilyUnavailable,
}

pub(super) fn selected_conversation<'a>(
    conversations: &'a [DirectConversationView],
    conversation_id: &str,
) -> Option<&'a DirectConversationView> {
    conversations
        .iter()
        .find(|conversation| conversation.conversation_id == conversation_id)
}

pub(super) fn requested_conversation_decision(
    load_succeeded: bool,
    conversations: &[DirectConversationView],
    conversation_id: &str,
) -> RequestedConversationDecision {
    if !load_succeeded {
        return RequestedConversationDecision::TemporarilyUnavailable;
    }
    if selected_conversation(conversations, conversation_id).is_some() {
        RequestedConversationDecision::Available
    } else {
        RequestedConversationDecision::Unavailable
    }
}

pub(super) fn encode_path_segment(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[(byte >> 4) as usize]));
            encoded.push(char::from(HEX[(byte & 0x0f) as usize]));
        }
    }
    encoded
}

pub(super) fn pending_direct_request_id<F>(
    pending: &mut Option<PendingDirectSend>,
    conversation_id: &str,
    text: &str,
    generate: F,
) -> Result<String, String>
where
    F: FnOnce() -> Result<String, String>,
{
    if let Some(existing) = pending.as_ref() {
        if existing.conversation_id == conversation_id && existing.text == text {
            return Ok(existing.request_id.clone());
        }
    }
    let request_id = generate()?;
    *pending = Some(PendingDirectSend {
        request_id: request_id.clone(),
        conversation_id: conversation_id.to_string(),
        text: text.to_string(),
    });
    Ok(request_id)
}

pub(super) fn apply_direct_messages(
    state: &mut DirectUiState,
    response: DirectMessageList,
) -> Result<bool, ()> {
    if state.selected_conversation_id.as_deref() != Some(response.conversation_id.as_str()) {
        return Err(());
    }
    if state.messages_known && state.messages == response.messages {
        return Ok(false);
    }
    state.messages_known = true;
    state.messages = response.messages;
    take_last_line(state);
    Ok(true)
}

/// Home has taken a message, so it stands in its conversation at once. The next
/// look puts Home's own record in its place, or has brought that already.
/// Answers whether the conversation is open.
pub(super) fn add_taken_message(
    state: &mut DirectUiState,
    request_id: &str,
    conversation_id: &str,
    text: &str,
    status: DirectSendStatus,
    now: u64,
) -> bool {
    if state.selected_conversation_id.as_deref() != Some(conversation_id) {
        note_last_line(state, conversation_id, text, now);
        return false;
    }
    state.taken += 1;
    let newest = state.messages.last().map_or(0, |last| last.created_at);
    if state
        .messages
        .iter()
        .all(|there| there.request_id.as_deref() != Some(request_id))
    {
        state.messages.push(DirectMessageView {
            message_id: request_id.to_string(),
            request_id: Some(request_id.to_string()),
            direction: DirectMessageDirection::Outgoing,
            text: text.to_string(),
            created_at: now.max(newest),
            delivery_state: match status {
                DirectSendStatus::Pending => DirectDeliveryState::Pending,
                DirectSendStatus::ReceiptSettled => DirectDeliveryState::ReceiptSettled,
            },
            delivery_issue: None,
        });
        take_last_line(state);
    }
    true
}

#[cfg(test)]
pub(super) fn selection_scoped_result<T>(
    requested_conversation_id: &str,
    current_conversation_id: Option<&str>,
    result: Result<T, u16>,
) -> Result<Option<T>, u16> {
    if current_conversation_id != Some(requested_conversation_id) {
        return Ok(None);
    }
    result.map(Some)
}

pub(super) fn should_clear_polled_transient_error(
    captured: Option<&str>,
    current: Option<&str>,
    current_is_transient: bool,
) -> bool {
    current_is_transient && captured.is_some() && captured == current
}

pub(super) fn remove_unavailable_conversation(state: &mut DirectUiState, conversation_id: &str) {
    state
        .conversations
        .retain(|conversation| conversation.conversation_id != conversation_id);
    if state.selected_conversation_id.as_deref() == Some(conversation_id) {
        state.selected_conversation_id = None;
        state.clear_messages();
        state.pending_send = None;
    }
    state.notice =
        Some("That conversation is no longer available. Choose another conversation.".to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conversation(id: &str, name: &str) -> DirectConversationView {
        DirectConversationView {
            conversation_id: id.to_string(),
            display_name: name.to_string(),
            removed: false,
            on_hold: false,
            unread: false,
            last: None,
        }
    }

    #[test]
    fn selected_contact_requires_an_exact_runtime_conversation() {
        let conversations = vec![conversation("direct:one", "Alice")];
        assert_eq!(
            selected_conversation(&conversations, "direct:one")
                .map(|conversation| conversation.display_name.as_str()),
            Some("Alice")
        );
        assert!(selected_conversation(&conversations, "direct:other").is_none());
        assert!(selected_conversation(&conversations, "").is_none());
    }

    #[test]
    fn requested_conversation_distinguishes_missing_from_transient_list_failure() {
        let conversations = vec![conversation("direct:one", "Alice")];
        assert_eq!(
            requested_conversation_decision(true, &conversations, "direct:one"),
            RequestedConversationDecision::Available
        );
        assert_eq!(
            requested_conversation_decision(true, &conversations, "direct:missing"),
            RequestedConversationDecision::Unavailable
        );
        assert_eq!(
            requested_conversation_decision(false, &conversations, "direct:one"),
            RequestedConversationDecision::TemporarilyUnavailable
        );
    }

    #[test]
    fn earlier_messages_are_offered_and_asked_for_until_home_has_no_more() {
        let message: DirectMessageView = serde_json::from_value(serde_json::json!({
            "message_id": "message:one",
            "direction": "incoming",
            "text": "hi",
            "created_at": 1,
            "delivery_state": "received",
        }))
        .unwrap();
        let mut state = DirectUiState {
            messages: vec![message.clone(); 199],
            ..DirectUiState::default()
        };
        assert!(!state.may_have_earlier());
        assert_eq!(state.earlier_query(), "");
        state.messages.push(message.clone());
        assert!(state.may_have_earlier());
        state.earlier_reads = 1;
        assert_eq!(state.earlier_query(), "&count=400");
        state.messages = vec![message; 230];
        assert!(!state.may_have_earlier());
        // Another conversation starts with its newest messages again.
        state.clear_messages();
        assert_eq!(state.earlier_query(), "");
    }

    #[test]
    fn a_message_that_home_has_taken_stands_in_its_conversation_once() {
        let mut state = DirectUiState {
            conversations: vec![conversation("direct:one", "Alice")],
            selected_conversation_id: Some("direct:one".into()),
            ..DirectUiState::default()
        };
        let take = |state: &mut DirectUiState, request: &str, place: &str| {
            let pending = DirectSendStatus::Pending;
            add_taken_message(state, request, place, "Hello  you", pending, 5)
        };
        assert!(take(&mut state, "request:1", "direct:one"));
        // Home's record came with a look before Home's answer did.
        assert!(take(&mut state, "request:1", "direct:one"));
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.conversations[0].line(), "You: Hello you");
        assert_eq!(state.taken, 2);
        // The clock of this browser is behind: the new message is still the last.
        state.messages[0].created_at = 9;
        assert!(take(&mut state, "request:2", "direct:one"));
        assert_eq!(state.messages[1].created_at, 9);
        // Another conversation is open by now.
        assert!(!take(&mut state, "request:3", "direct:two"));
        assert_eq!((state.messages.len(), state.taken), (2, 3));

        let mut home = state.messages.clone();
        home[0].message_id = "message:1".into();
        home[1].message_id = "message:2".into();
        let response = DirectMessageList {
            conversation_id: "direct:one".into(),
            messages: home.clone(),
        };
        assert_eq!(apply_direct_messages(&mut state, response), Ok(true));
        assert_eq!(state.messages, home);
    }

    #[test]
    fn opaque_conversation_selector_is_one_encoded_path_segment() {
        assert_eq!(
            encode_path_segment("direct:sha256:one/two"),
            "direct%3Asha256%3Aone%2Ftwo"
        );
    }

    #[test]
    fn failed_direct_send_reuses_one_request_id_until_intent_changes() {
        let mut pending = None;
        let first = pending_direct_request_id(&mut pending, "direct:one", "hello", || {
            Ok("chat-message:00000000000000000000000000000001".to_string())
        })
        .unwrap();
        assert_eq!(
            pending_direct_request_id(&mut pending, "direct:one", "hello", || {
                panic!("exact retry must not mint another request id")
            })
            .unwrap(),
            first
        );
        let changed = pending_direct_request_id(&mut pending, "direct:one", "changed", || {
            Ok("chat-message:00000000000000000000000000000002".to_string())
        })
        .unwrap();
        assert_ne!(first, changed);
    }

    #[test]
    fn pending_and_settled_responses_are_strict_delivery_states() {
        let pending: DirectSendResponse =
            serde_json::from_value(serde_json::json!({"status":"pending"})).unwrap();
        let settled: DirectSendResponse =
            serde_json::from_value(serde_json::json!({"status":"receipt_settled"})).unwrap();
        assert_eq!(pending.status, DirectSendStatus::Pending);
        assert_eq!(settled.status, DirectSendStatus::ReceiptSettled);
        assert!(valid_direct_send_response(202, pending.status));
        assert!(valid_direct_send_response(200, settled.status));
        assert!(!valid_direct_send_response(200, pending.status));
        assert!(!valid_direct_send_response(202, settled.status));
        assert!(serde_json::from_value::<DirectSendResponse>(
            serde_json::json!({"status":"accepted"})
        )
        .is_err());
    }

    #[test]
    fn direct_read_model_renders_only_bounded_product_fields() {
        let messages: DirectMessageList = serde_json::from_value(serde_json::json!({
            "conversation_id": "direct:one",
            "messages": [{
                "message_id": "message:one",
                "direction": "outgoing",
                "text": "hello",
                "created_at": 42,
                "delivery_state": "receipt_settled"
            }]
        }))
        .unwrap();
        let mut state = DirectUiState {
            selected_conversation_id: Some("direct:one".to_string()),
            ..DirectUiState::default()
        };
        assert!(apply_direct_messages(&mut state, messages).unwrap());
        assert_eq!(
            state.messages[0].direction,
            DirectMessageDirection::Outgoing
        );
        assert_eq!(state.messages[0].delivery_state.label(), None);

        // Without a receipt, expiry leaves delivery unconfirmed.
        let expired: DirectMessageList = serde_json::from_value(serde_json::json!({
            "conversation_id": "direct:one",
            "messages": [{
                "message_id": "message:two",
                "direction": "outgoing",
                "text": "abandoned",
                "created_at": 43,
                "delivery_state": "expired"
            }]
        }))
        .unwrap();
        assert!(apply_direct_messages(&mut state, expired).unwrap());
        assert_eq!(
            state.messages[0].delivery_state,
            DirectDeliveryState::Expired
        );
        assert_eq!(state.messages[0].delivery_state.label(), Some("Expired"));
    }

    #[test]
    fn a_removed_contact_ends_a_pending_message_and_offers_no_retry() {
        assert_eq!(
            shown_delivery_state(true, DirectDeliveryState::Pending),
            DirectDeliveryState::Expired
        );
        assert_eq!(
            shown_delivery_state(true, DirectDeliveryState::Pending).label(),
            Some("Expired")
        );
        assert_eq!(
            shown_delivery_state(false, DirectDeliveryState::Pending),
            DirectDeliveryState::Pending
        );
        assert!(!retry_offered(true, DirectDeliveryState::Pending));
        assert!(!retry_offered(true, DirectDeliveryState::Expired));
        assert!(retry_offered(false, DirectDeliveryState::Pending));
    }

    #[test]
    fn pending_note_waits_on_this_session_clock_not_created_at() {
        let message = |id: &str, created_at: u64, state: &str| -> DirectMessageView {
            serde_json::from_value(serde_json::json!({
                "message_id": id, "request_id": format!("chat-message:{id}"),
                "direction": "outgoing", "text": "hi", "created_at": created_at,
                "delivery_state": state,
            }))
            .unwrap()
        };
        // One created_at far behind and one far ahead of the browser clock:
        // both wait exactly the threshold from when this session saw them.
        let mut seen = BTreeMap::new();
        let first = 5_000.0;
        let messages = [
            message("old", 1, "pending"),
            message("future", u64::MAX, "pending"),
        ];
        track_pending_since(&mut seen, &messages, first);
        track_pending_since(&mut seen, &messages, first + 30_000.0);
        for id in ["old", "future"] {
            assert_eq!(seen[id], first, "first sight is kept");
            assert_eq!(pending_note_wait_ms(seen[id], first), PENDING_NOTE_AFTER_MS);
            assert_eq!(
                pending_note_wait_ms(seen[id], first + PENDING_NOTE_AFTER_MS - 1.0),
                1.0
            );
            assert_eq!(
                pending_note_wait_ms(seen[id], first + PENDING_NOTE_AFTER_MS),
                0.0
            );
        }
        // Settled messages are forgotten; other conversations' are kept.
        seen.insert("elsewhere".to_string(), 1.0);
        track_pending_since(&mut seen, &[message("old", 1, "receipt_settled")], first);
        assert!(!seen.contains_key("old") && seen.contains_key("elsewhere"));
        let incoming: DirectMessageView = serde_json::from_value(serde_json::json!({
            "message_id": "in", "direction": "incoming", "text": "hi", "created_at": 1,
            "delivery_state": "received",
        }))
        .unwrap();
        track_pending_since(&mut seen, &[incoming], first);
        assert!(!seen.contains_key("in"));
    }

    #[test]
    fn pending_note_claims_retries_only_for_a_current_contact() {
        assert_eq!(pending_delivery_note(false, true, None, None), None);
        assert_eq!(
            pending_delivery_note(true, true, None, None).unwrap(),
            "Delivery unconfirmed. Your Home keeps trying while you are signed in, for up to 24 hours."
        );
        // The Runtime does not retry a removed contact's messages.
        assert_eq!(
            pending_delivery_note(true, false, None, None).unwrap(),
            "Delivery unconfirmed."
        );
        // A manual Retry shows when it ran, even before the threshold.
        assert_eq!(
            pending_delivery_note(false, true, Some("14:03"), None).unwrap(),
            "Delivery unconfirmed. Your Home keeps trying while you are signed in, for up to 24 hours. Tried again at 14:03."
        );
    }

    #[test]
    fn delivery_note_has_one_retry_claim_and_none_for_removed_contacts() {
        for issue in [
            DirectDeliveryIssue::PeerUnreachable,
            DirectDeliveryIssue::SystemDnsUnavailable,
            DirectDeliveryIssue::ReceiptWaitPassed,
        ] {
            let active = pending_delivery_note(true, true, None, Some(issue)).unwrap();
            assert_eq!(active.matches("trying").count(), 1);
            let removed = pending_delivery_note(true, false, None, Some(issue)).unwrap();
            assert!(!removed.contains("trying"));
            assert!(!removed.contains("DNS"));
        }
    }

    #[test]
    fn failed_delivery_explains_only_fixed_reasons_and_keeps_retry_window() {
        let uncertain =
            pending_delivery_note(true, true, None, Some(DirectDeliveryIssue::PeerUnreachable))
                .unwrap();
        assert!(!uncertain.contains("cannot reach"));
        assert!(!uncertain.contains("is off"));
        assert!(!uncertain.contains("network"));
        assert!(uncertain.contains("If your Profile is now on another computer, send from there."));
        for (issue, text) in [
            (
                DirectDeliveryIssue::PeerUnreachable,
                "Check that both Homes",
            ),
            (
                DirectDeliveryIssue::SystemDnsUnavailable,
                "Check your connection",
            ),
            (
                DirectDeliveryIssue::ReceiptWaitPassed,
                "delivery receipt in time",
            ),
        ] {
            assert!(pending_delivery_note(true, true, None, Some(issue))
                .unwrap()
                .contains(text));
            assert!(pending_delivery_note(true, true, None, Some(issue))
                .unwrap()
                .contains("24 hours"));
            assert_eq!(pending_delivery_note(false, true, None, Some(issue)), None);
        }
    }

    #[test]
    fn retry_fields_are_opted_product_fields_and_terminal_codes_are_distinct() {
        let messages: DirectMessageList = serde_json::from_value(serde_json::json!({
            "conversation_id":"direct:one", "messages":[{
                "message_id":"message:one", "request_id":"chat-message:one",
                "direction":"outgoing", "text":"hello", "created_at":42, "delivery_state":"pending"
            }]
        }))
        .unwrap();
        assert_eq!(
            messages.messages[0].request_id.as_deref(),
            Some("chat-message:one")
        );
        assert_eq!(messages.messages[0].delivery_state.label(), Some("Sending"));
        let legacy: DirectConversationList =
            serde_json::from_value(serde_json::json!({"conversations":[]})).unwrap();
        assert_eq!(legacy.community_unread, None);
        let current: DirectConversationList =
            serde_json::from_value(serde_json::json!({"conversations":[],"community_unread":true}))
                .unwrap();
        assert_eq!(current.community_unread, Some(true));
        assert!(terminal_retry_detail(Some("retry_expired"))
            .unwrap()
            .contains("24-hour"));
        assert!(terminal_retry_detail(Some("retry_unavailable"))
            .unwrap()
            .contains("unavailable"));
        assert!(terminal_retry_detail(Some("conflict")).is_none());
        assert!(terminal_retry_detail(None).is_none());
        let retry = DirectSendInput {
            request_id: "old",
            conversation_id: "direct:one",
            text: "hello",
            retry_existing: true,
        };
        assert_eq!(serde_json::to_value(retry).unwrap()["retry_existing"], true);
    }

    #[test]
    fn stale_direct_read_success_and_error_cannot_change_a_new_selection() {
        assert_eq!(
            selection_scoped_result("direct:old", Some("direct:new"), Ok::<_, u16>(42)),
            Ok(None)
        );
        let shared_state = DirectUiState::default();
        let stale_403 = selection_scoped_result::<()>(
            "direct:old",
            shared_state.selected_conversation_id.as_deref(),
            Err(403),
        );
        assert_eq!(stale_403, Ok(None));
        assert!(shared_state.selected_conversation_id.is_none());
        assert!(shared_state.notice.is_none());
        assert_eq!(
            selection_scoped_result::<()>("direct:current", Some("direct:current"), Err(403)),
            Err(403)
        );
    }

    #[test]
    fn poll_clears_only_the_same_transient_error_it_observed() {
        assert!(should_clear_polled_transient_error(
            Some("old error"),
            Some("old error"),
            true,
        ));
        assert!(!should_clear_polled_transient_error(
            Some("old error"),
            Some("new error"),
            true,
        ));
        assert!(!should_clear_polled_transient_error(
            Some("old error"),
            Some("old error"),
            false,
        ));
    }

    fn wrote(id: &str, created_at: u64, outgoing: bool, text: &str) -> DirectConversationView {
        DirectConversationView {
            last: Some(DirectLastLine {
                text: text.into(),
                created_at,
                outgoing,
            }),
            ..conversation(id, id)
        }
    }

    #[test]
    fn a_contact_with_a_new_key_is_not_called_removed() {
        let mut held = wrote("held", 900, false, "bye");
        assert_eq!(held.closed(), "");
        (held.removed, held.on_hold) = (true, true);
        assert_eq!(held.line(), "New key: confirm it in People");
        held.on_hold = false;
        assert_eq!(held.line(), "Removed contact");
        // Home names it only then, so a list without it is read as before.
        let view: DirectConversationView = serde_json::from_value(serde_json::json!({
            "conversation_id": "direct:a", "display_name": "Bo", "removed": false
        }))
        .unwrap();
        assert!(!view.on_hold);
    }

    #[test]
    fn the_list_puts_the_newest_person_first_and_says_what_was_written() {
        let mut gone = wrote("gone", 900, false, "bye");
        gone.removed = true;
        let mut news = conversation("news", "news");
        news.unread = true;
        let rows = [
            conversation("b-silent", "Bea"),
            wrote("early", 100, false, "Got the file, thank you!"),
            gone,
            conversation("a-silent", "ada"),
            wrote("late", 200, true, "See you at three?"),
            news,
        ];
        let shown: Vec<_> = in_list_order(&rows)
            .iter()
            .map(|row| (row.conversation_id.as_str(), row.line()))
            .collect();
        let expected = [
            ("late", "You: See you at three?"),
            ("early", "Got the file, thank you!"),
            ("a-silent", "No messages yet"),
            ("b-silent", "No messages yet"),
            ("news", "New message"),
            ("gone", "Removed contact"),
        ];
        assert_eq!(shown, expected.map(|(id, line)| (id, line.to_string())));
    }

    #[test]
    fn the_newest_lines_are_asked_for_only_when_one_is_missing_or_unread() {
        let mut state = DirectUiState::default();
        assert!(!state.last_lines_known, "the first list brings them");
        let nora = wrote("nora", 100, false, "Hello");
        assert!(take_conversations(&mut state, vec![nora.clone()], true));
        assert!(state.last_lines_known);

        // The polls that follow come without lines. Nothing is new.
        let quiet = conversation("nora", "nora");
        assert!(!take_conversations(&mut state, vec![quiet.clone()], false));
        assert_eq!(state.conversations[0], nora, "her line stays");
        assert!(state.last_lines_known);

        // She writes, and writes again before anybody reads it. Every poll asks.
        let mut unread = quiet.clone();
        unread.unread = true;
        assert!(take_conversations(&mut state, vec![unread], false));
        assert!(!state.last_lines_known);
        for (at, text) in [(200, "Still there?"), (300, "Call me")] {
            let mut newer = wrote("nora", at, false, text);
            newer.unread = true;
            assert!(take_conversations(&mut state, vec![newer], true));
            assert_eq!(state.conversations[0].line(), text);
            assert!(!state.last_lines_known, "one more message may follow");
        }

        // Once it is read, one more list brings the lines, and that is all.
        let read = wrote("nora", 300, false, "Call me");
        assert!(take_conversations(&mut state, vec![read.clone()], true));
        assert!(!take_conversations(&mut state, vec![quiet.clone()], false));
        assert_eq!(state.conversations[0], read);
        assert!(state.last_lines_known);

        // So does somebody new.
        let ana = conversation("ana", "ana");
        assert!(take_conversations(&mut state, vec![quiet, ana], false));
        assert!(!state.last_lines_known);
    }

    #[test]
    fn the_open_conversation_keeps_its_own_line_up_to_date() {
        let mut state = DirectUiState {
            selected_conversation_id: Some("nora".into()),
            conversations: vec![conversation("nora", "nora"), conversation("ana", "ana")],
            ..DirectUiState::default()
        };
        let messages = serde_json::from_value(serde_json::json!({
            "conversation_id": "nora",
            "messages": [{
                "message_id": "message:one",
                "request_id": "request:one",
                "direction": "outgoing",
                "text": "See you\n at three?",
                "created_at": 42,
                "delivery_state": "receipt_settled"
            }]
        }))
        .unwrap();
        assert_eq!(apply_direct_messages(&mut state, messages), Ok(true));
        assert_eq!(state.conversations[0].line(), "You: See you at three?");
        assert_eq!(state.conversations[1].last, None);
    }

    #[test]
    fn an_empty_conversation_clears_its_line_and_a_send_in_another_chat_updates_that_line() {
        let mut state = DirectUiState {
            selected_conversation_id: Some("nora".into()),
            conversations: vec![conversation("nora", "nora"), conversation("ana", "ana")],
            ..DirectUiState::default()
        };
        let one = serde_json::from_value(serde_json::json!({
            "conversation_id": "nora",
            "messages": [{
                "message_id": "message:one",
                "request_id": "request:one",
                "direction": "outgoing",
                "text": "See you",
                "created_at": 42,
                "delivery_state": "receipt_settled"
            }]
        }))
        .unwrap();
        assert_eq!(apply_direct_messages(&mut state, one), Ok(true));
        assert_eq!(state.conversations[0].line(), "You: See you");
        let empty = DirectMessageList {
            conversation_id: "nora".into(),
            messages: vec![],
        };
        assert_eq!(apply_direct_messages(&mut state, empty), Ok(true));
        assert_eq!(state.conversations[0].line(), "No messages yet");
        state.selected_conversation_id = Some("ana".into());
        assert!(!add_taken_message(
            &mut state,
            "request:two",
            "nora",
            "Later",
            DirectSendStatus::Pending,
            50
        ));
        assert_eq!(state.conversations[0].line(), "You: Later");
        assert_eq!(state.conversations[1].last, None);
    }

    #[test]
    fn unavailable_current_conversation_returns_to_selector_without_a_fallback() {
        let mut state = DirectUiState {
            selected_conversation_id: Some("direct:old".to_string()),
            conversations: vec![
                conversation("direct:old", "Old"),
                conversation("direct:other", "Other"),
            ],
            pending_send: Some(PendingDirectSend {
                request_id: "chat-message:00000000000000000000000000000001".to_string(),
                conversation_id: "direct:old".to_string(),
                text: "hello".to_string(),
            }),
            ..DirectUiState::default()
        };
        remove_unavailable_conversation(&mut state, "direct:old");
        assert!(state.selected_conversation_id.is_none());
        assert!(state.pending_send.is_none());
        assert_eq!(
            state.conversations,
            vec![conversation("direct:other", "Other")]
        );
        assert_eq!(
            state.notice.as_deref(),
            Some("That conversation is no longer available. Choose another conversation.")
        );
    }

    #[test]
    fn message_projection_rejects_authority_and_topology_fields() {
        assert!(
            serde_json::from_value::<DirectMessageList>(serde_json::json!({
                "conversation_id": "direct:one",
                "messages": [{
                    "message_id": "message:one",
                    "direction": "incoming",
                    "text": "hello",
                    "created_at": 42,
                    "delivery_state": "received",
                    "sender_profile_did": "did:key:hidden"
                }]
            }))
            .is_err()
        );
    }
}
