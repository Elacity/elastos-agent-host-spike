//! Profile-contact-gated direct message envelopes and protected local state.
//!
//! This module deliberately does not share the default conversation's gossip
//! storage or transport. A direct envelope names Profile identities; Carrier
//! routes the exact envelope to the endpoint selected from the accepted signed
//! Profile. The scoped envelope signer and the route endpoint are verified
//! independently.

use crate::provider_claims::register_builtin;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use base64::Engine as _;
use elastos_common::collaboration_protocol::{
    canonical_collaboration_message_bytes, canonical_signed_collaboration_message_bytes,
    collaboration_message_envelope_sha256, CollaborationMessage, CollaborationRecipient,
    CollaborationRecipientKind, SignedCollaborationMessage, COLLABORATION_MESSAGE_SCHEMA_V1,
    COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1, MAX_COLLABORATION_CLOCK_SKEW_SECS,
    MAX_COLLABORATION_PAYLOAD_BYTES,
};
use elastos_identity::DidSigner;
use elastos_runtime::provider::{
    Provider, ProviderCarrierRoute, ProviderError, ProviderInvocation, ProviderInvocationTransport,
    ProviderRegistry, ProviderTransfer,
};
use serde::{Deserialize, Serialize};

use crate::auth::{read_principal_root_object, write_protected_principal_root_object};
use crate::collaboration_network::VerifiedCollaborationNetworkProfile;
use crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument;
use crate::collaboration_protocol::{
    validate_id, validate_payload_type, verify_collaboration_acceptance_receipt,
    verify_collaboration_message, VerifiedCollaborationMessage,
};
use crate::crypto::{sign_in_domain, DomainSigner};

pub(crate) mod app_calls;
pub(crate) mod app_inbox;
mod checked;
#[cfg(unix)]
pub(crate) mod commands;
pub(crate) mod content;
pub(crate) mod files;
pub(crate) mod notes;
pub(crate) mod numbers;
pub(crate) mod receive;
mod saving;
pub(crate) mod view;
pub(crate) mod waiting;

use content::DirectMessageContent;
mod conversations;
mod delivery;
pub(crate) use conversations::*;

pub(crate) const DIRECT_MESSAGE_PROVIDER_SCHEME: &str = "collaboration-direct";
pub(crate) const DIRECT_MESSAGE_PROVIDER_OP: &str = "deliver";
/// Contact revocations ride the same pair channel with their own op, because
/// their receive rule differs from a message's: an already-removed pair must
/// still settle the sender's retry instead of refusing an unknown sender.
pub(crate) const DIRECT_REVOCATION_PROVIDER_OP: &str = "revoke";
/// A contact's acceptance of a request by DID, for the person who asked: the
/// signed answer and Profile that the Community node carries too.
const DIRECT_ACCEPTANCE_PROVIDER_OP: &str = "accept";

/// The explicit declared read policy for a conversation whose relationship
/// ended. Refusing a read is a capability, not a side effect: history the
/// product ingested stays readable after removal, while sending and receiving
/// stop. A future app-declared retention policy replaces this constant with a
/// per-app declaration; until then this is the one place the choice lives, and
/// Runtime enforces it rather than letting an emergent refusal decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectHistoryPolicy {
    ReadableAfterRemoval,
}

pub(crate) const DECLARED_DIRECT_HISTORY_POLICY: DirectHistoryPolicy =
    DirectHistoryPolicy::ReadableAfterRemoval;
pub(crate) const DIRECT_MESSAGE_PAYLOAD_TYPE: &str = "elastos.chat.direct-message/v1";
const DIRECT_MESSAGE_STATE_SCHEMA: &str = "elastos.chat.direct-message-store/v1";
const DIRECT_MESSAGE_STATE_OBJECT: &str = ".AppData/ElastOS/Chat/direct-messages.json";
/// Messages with a photo, a file, an answer or a time of writing. They have a
/// file of their own, so that a Home that goes back to the version before still
/// opens every other message, and finds these again after the next update.
const NEWER_MESSAGE_STATE_SCHEMA: &str = "elastos.chat.direct-message-store/v2";
const NEWER_MESSAGE_STATE_OBJECT: &str = ".AppData/ElastOS/Chat/direct-messages-newer.json";
/// Everything that decides which messages a person has, and which are deleted.
#[cfg(unix)]
pub(crate) const STORED_OBJECTS: [&str; 3] = [
    DIRECT_MESSAGE_STATE_OBJECT,
    NEWER_MESSAGE_STATE_OBJECT,
    notes::NOTES_OBJECT,
];
const MAX_DIRECT_MESSAGE_STATE_BYTES: usize = 24 * 1024 * 1024;
pub(crate) const MAX_DIRECT_MESSAGES: usize = 4_096;
/// The part of the store (one in four) that one contact's messages may take
/// while Home may not delete them yet. Past it Home refuses that contact's next
/// message, their Home keeps trying, and there is room for everybody else.
const LIVE_INCOMING_STORE_PARTS: usize = 4;
/// What Chat gets of a conversation until the person asks for earlier messages.
const MAX_DIRECT_MESSAGE_READ_RECORDS: usize = 200;
const MAX_DIRECT_MESSAGE_TEXT_BYTES: usize = 8 * 1024;
const DIRECT_MESSAGE_TTL_SECS: u64 = 24 * 60 * 60;
/// Declared end-of-life for direct chat messages: an envelope the peer never
/// acknowledged within its lifetime becomes terminal and visibly `expired`.
const DECLARED_DIRECT_MESSAGE_END_OF_LIFE: crate::collaboration_delivery::DeliveryEndOfLife =
    crate::collaboration_delivery::DeliveryEndOfLife::TerminalExpired;
const DIRECT_PROVIDER_TIMEOUT_MS: u64 = 5_000;
const MAX_DIRECT_CONTEXTS: usize = 32;
const MAX_DIRECT_WIRE_BASE64_BYTES: usize = 128 * 1024;

/// One lock for each person's messages, by the root of their files: a change to a
/// full store takes seconds, and nobody else's messages wait for it.
static DIRECT_MESSAGE_MUTATION_LOCKS: Mutex<BTreeMap<String, Arc<Mutex<()>>>> =
    Mutex::new(BTreeMap::new());

#[cfg(test)]
thread_local! {
    /// Signatures of stored entries checked on this thread.
    static STORED_SIGNATURE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone)]
pub(crate) struct DirectMessageStore {
    data_root: PathBuf,
    principal_id: String,
    localhost_root: String,
    network: VerifiedCollaborationNetworkProfile,
    local_profile: VerifiedCollaborationProfileDocument,
}

#[derive(Clone)]
pub(crate) struct CollaborationDirectMessageService {
    inner: Arc<DirectServiceInner>,
}

struct DirectServiceInner {
    signing_key: DidSigner,
    network: VerifiedCollaborationNetworkProfile,
    registry: crate::collaboration_delivery::DeliveryRegistry,
    contexts: Mutex<BTreeMap<String, DirectContext>>,
    recovered_roots: Mutex<BTreeSet<crate::collaboration_discovery_runtime::RecoveredProfileRoot>>,
    retry_offsets: Mutex<BTreeMap<String, usize>>,
    failure_warning: Mutex<Option<std::time::Instant>>,
    delivery_issues: Mutex<BTreeMap<String, DirectDeliveryIssue>>,
    /// What waits for each person's apps, by their Profile.
    app_inboxes: Mutex<BTreeMap<String, app_inbox::AppInbox>>,
    /// Empty unless this Home offers the command set.
    #[cfg(unix)]
    commands: OnceLock<Arc<commands::HomeCommands>>,
    numbers: Mutex<numbers::Memory>,
    /// When each conversation with waiting messages is tried again.
    waiting: Mutex<waiting::Schedule>,
    app_calls: Mutex<BTreeMap<String, app_calls::AppCalls>>,
}

#[derive(Clone)]
struct DirectContext {
    contact_store: Arc<crate::collaboration_contact_store::CollaborationContactStore>,
    message_store: Arc<DirectMessageStore>,
    profile: VerifiedCollaborationProfileDocument,
    authority: DirectContextAuthority,
}

#[derive(Clone)]
enum DirectContextAuthority {
    Session {
        session_id: String,
        proof_binding_id: Option<String>,
        grant_id: String,
    },
    /// Registered by the Runtime at startup for the person who owns this
    /// Home, so a contact can deliver to them whenever their Home is
    /// running. Receiving is gated by the durable relationship — a signed
    /// envelope from an accepted contact — not by whether its owner
    /// happens to have a browser open. Sending still requires a session,
    /// because sending acts on the person's behalf.
    ///
    /// Carries the proof binding it was registered for so the durable
    /// authority stays revocable: a session-owned context dies with its
    /// session, and this one must die when the passkey behind it is
    /// revoked, or revoking a stolen laptop's passkey would stop the tabs
    /// and leave the Runtime receiving.
    RuntimeOwned { proof_binding_id: String },
    #[cfg(all(test, unix))]
    VerifiedForTest,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectDeliveryRequest {
    op: String,
    message: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectDeliveryResponse {
    status: String,
    receipt: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectAcceptanceRequest {
    op: String,
    receipt: String,
    recipient_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectMessageRecord {
    pub(crate) envelope_bytes: Vec<u8>,
    pub(crate) incoming: bool,
    pub(crate) recorded_at: u64,
    pub(crate) saved: Saved,
    pub(crate) receipt_settled: bool,
}

/// Whether the number of a line says when it was saved, and the second of the
/// clock that counts for its place. Older lines have only that second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Saved {
    ByTheClock(u64),
    InOrder(u64),
}

/// Local attempt diagnostics. Signed messages and peer receipts keep their
/// original bytes. Only these fixed reasons cross the app boundary.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DirectDeliveryIssue {
    PeerUnreachable,
    SystemDnsUnavailable,
    ReceiptWaitPassed,
    /// Home cannot read which messages the person deleted, so it sends none.
    ChatNotesUnreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectDeliveryStatus {
    ReceiptSettled,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectApiError {
    InvalidRequest,
    ForbiddenConversation,
    IntentConflict,
    RetryExpired,
    RetryUnavailable,
    Authority,
    ServiceUnavailable,
    Internal,
}

impl std::fmt::Display for DirectApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRequest => "invalid direct message request",
            Self::ForbiddenConversation => "direct conversation is unavailable",
            Self::IntentConflict => "direct message request_id conflicts with durable intent",
            Self::RetryExpired => "the direct message delivery window has ended",
            Self::RetryUnavailable => "the original direct message is no longer available to retry",
            Self::Authority => "direct message authority is unavailable",
            Self::ServiceUnavailable => "direct messaging is unavailable on this Home",
            Self::Internal => "direct message operation failed",
        })
    }
}

impl std::error::Error for DirectApiError {}

fn validate_direct_send_request(
    request_id: &str,
    conversation_id: &str,
    text: &str,
) -> Result<(), DirectApiError> {
    if validate_id(request_id, "direct message request_id").is_err()
        || validate_id(conversation_id, "direct conversation_id").is_err()
        || text.len() > MAX_DIRECT_MESSAGE_TEXT_BYTES
        || text.trim().is_empty()
    {
        return Err(DirectApiError::InvalidRequest);
    }
    Ok(())
}

/// A message as the list of conversations needs it.
pub(crate) struct ListedMessage {
    envelope: SignedCollaborationMessage,
    pub(crate) record: DirectMessageRecord,
    /// The person took it out of their own Home.
    deleted: bool,
}

/// As `collaboration_message_envelope_sha256`, for the thousands of entries that a store holds.
fn stored_envelope_hash(envelope: &[u8]) -> String {
    let hash = crate::crypto::sha256_of_file_bytes(envelope);
    format!("sha256:{}", hex::encode(hash))
}

/// As much of a message as a row of a list has room for.
const LAST_MESSAGE_CHARS: usize = 120;

fn first_line_of(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    words.chars().take(LAST_MESSAGE_CHARS).collect()
}

/// One message that Chat found for its person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectMessageFound {
    pub(crate) message_id: String,
    pub(crate) conversation_id: String,
    pub(crate) display_name: String,
    pub(crate) incoming: bool,
    pub(crate) text: String,
    pub(crate) created_at: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct DirectMessageSummary {
    pub(crate) message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) request_id: Option<String>,
    pub(crate) direction: &'static str,
    pub(crate) text: String,
    pub(crate) created_at: u64,
    pub(crate) delivery_state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) delivery_issue: Option<DirectDeliveryIssue>,
}

pub(crate) struct DirectSendAuthority<'a> {
    pub(crate) contact_store: Arc<crate::collaboration_contact_store::CollaborationContactStore>,
    pub(crate) profile: VerifiedCollaborationProfileDocument,
    pub(crate) session_id: &'a str,
    pub(crate) proof_binding_id: Option<&'a str>,
    pub(crate) grant_id: &'a str,
    /// The authority actor the caller's validated launch token proved against
    /// the session grant. Browser windows act under Home authority, so their
    /// grants enumerate "home", not the executable capsule.
    pub(crate) authority_app: &'a str,
}

pub(crate) struct DirectSendIntent<'a> {
    pub(crate) request_id: &'a str,
    pub(crate) conversation_id: &'a str,
    pub(crate) text: &'a str,
    pub(crate) retry_existing: bool,
    pub(crate) now: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectMessageState {
    schema: String,
    network_id: String,
    local_profile_did: String,
    messages: Vec<StoredMessage>,
    receipts: Vec<StoredReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredMessage {
    envelope: String,
    incoming: bool,
    recorded_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredReceipt {
    message_envelope_sha256: String,
    envelope: String,
}

/// The plain form that every released Home writes and reads.
#[cfg(all(test, unix))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectMessagePayload {
    pub(crate) request_id: String,
    pub(crate) text: String,
}

impl DirectMessageStore {
    pub(crate) fn new(
        data_root: &Path,
        principal_id: &str,
        localhost_root: &str,
        network: VerifiedCollaborationNetworkProfile,
        local_profile: VerifiedCollaborationProfileDocument,
        local_device_did: &str,
    ) -> anyhow::Result<Self> {
        if principal_id.trim().is_empty() || localhost_root.trim().is_empty() {
            anyhow::bail!("direct message store requires a principal-scoped root");
        }
        if !local_profile.authorizes_endpoint(local_device_did) {
            anyhow::bail!("direct message Profile does not authorize the current device DID");
        }
        Ok(Self {
            data_root: data_root.to_path_buf(),
            principal_id: principal_id.to_string(),
            localhost_root: localhost_root.to_string(),
            network,
            local_profile,
        })
    }

    pub(crate) fn local_profile_did(&self) -> &str {
        &self.local_profile.document().profile_did
    }

    pub(crate) fn records(&self) -> anyhow::Result<Vec<DirectMessageRecord>> {
        let Some(DirectMessageState {
            messages, receipts, ..
        }) = self.load()?
        else {
            return Ok(Vec::new());
        };
        let notes = self.notes_or_none();
        let settled: HashMap<&str, &StoredReceipt> = receipts
            .iter()
            .map(|receipt| (receipt.message_envelope_sha256.as_str(), receipt))
            .collect();
        messages
            .into_iter()
            .map(|entry| {
                let envelope_bytes = decode(&entry.envelope, "direct message")?;
                let message_hash = stored_envelope_hash(&envelope_bytes);
                let receipt = settled.get(message_hash.as_str()).copied();
                let came = receipt.filter(|_| entry.incoming).map(std::slice::from_ref);
                let came_at = waiting::receipt_time(came.unwrap_or_default(), &message_hash)?;
                Ok(DirectMessageRecord {
                    envelope_bytes,
                    incoming: entry.incoming,
                    recorded_at: entry.recorded_at,
                    saved: notes.saved(entry.recorded_at, came_at),
                    receipt_settled: receipt.is_some(),
                })
            })
            .collect()
    }

    pub(crate) fn has_receipt(&self, message_hash: &str) -> anyhow::Result<bool> {
        Ok(self.load()?.is_some_and(|state| {
            state
                .receipts
                .iter()
                .any(|receipt| receipt.message_envelope_sha256 == message_hash)
        }))
    }

    fn receipt(&self, message_hash: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let Some(state) = self.load()? else {
            return Ok(None);
        };
        state
            .receipts
            .iter()
            .find(|entry| entry.message_envelope_sha256 == message_hash)
            .map(|entry| decode(&entry.envelope, "direct receipt"))
            .transpose()
    }

    pub(crate) fn persist_message(
        &self,
        envelope_bytes: &[u8],
        incoming: bool,
        now: u64,
    ) -> anyhow::Result<bool> {
        self.persist_message_with_limits(
            envelope_bytes,
            incoming,
            now,
            MAX_DIRECT_MESSAGES,
            MAX_DIRECT_MESSAGE_STATE_BYTES,
        )
    }

    fn persist_message_with_limits(
        &self,
        envelope_bytes: &[u8],
        incoming: bool,
        now: u64,
        max_messages: usize,
        max_bytes: usize,
    ) -> anyhow::Result<bool> {
        let message = self.validate_persisted_message(envelope_bytes, incoming)?;
        self.mutate(|state| {
            let hash = collaboration_message_envelope_sha256(envelope_bytes);
            if state
                .messages
                .iter()
                .map(|entry| decode(&entry.envelope, "direct message"))
                .collect::<anyhow::Result<Vec<_>>>()?
                .iter()
                .any(|bytes| collaboration_message_envelope_sha256(bytes) == hash)
            {
                return Ok(false);
            }
            let envelope = encode(envelope_bytes);
            if incoming {
                let content = DirectMessageContent::of(&message)?;
                if self.already_received(&state.messages, &message, &content)? {
                    return Ok(false);
                }
                let (mut messages, mut bytes) = (1, envelope.len());
                for entry in state.messages.iter().filter(|entry| entry.incoming) {
                    let (_, stored) = stored_message(entry)?;
                    if stored.sender_profile_did == message.sender_profile_did
                        && !terminal(&stored, now)
                    {
                        messages += 1;
                        bytes += entry.envelope.len();
                    }
                }
                if messages > max_messages / LIVE_INCOMING_STORE_PARTS
                    || bytes > max_bytes / LIVE_INCOMING_STORE_PARTS
                {
                    anyhow::bail!("direct message sender is over the daily limit");
                }
            }
            let recorded_at = self.next_line(state, now)?;
            state.messages.push(StoredMessage {
                envelope,
                incoming,
                recorded_at,
            });
            self.prune_for_capacity(
                state,
                &message.conversation_id,
                now,
                max_messages,
                max_bytes,
            )?;
            Ok(true)
        })
    }

    /// Claim a send intent and its original signed bytes in one durable mutation.
    /// Preparing and persisting a new identity happens only after the locked
    /// lookup proves this request has no existing claim.
    fn claim_outgoing_intent(
        &self,
        intent: DirectMessageIntent<'_>,
        retry_existing: bool,
        now: u64,
        prepare: impl FnOnce(u64) -> anyhow::Result<Vec<u8>>,
    ) -> Result<Vec<u8>, DirectApiError> {
        let DirectMessageIntent {
            request_id,
            conversation_id,
            recipient_profile_did,
            text,
        } = intent;
        self.mutate(|state| {
            let notes = self.notes()?;
            if notes.is_own_deleted(conversation_id, request_id) {
                return Err(DirectApiError::RetryUnavailable.into());
            }
            for entry in state.messages.iter().filter(|entry| !entry.incoming) {
                let bytes = decode(&entry.envelope, "direct message")?;
                let envelope: SignedCollaborationMessage = serde_json::from_slice(&bytes)?;
                let payload = DirectMessageContent::of(&envelope.payload)?;
                if payload.request_id != request_id {
                    continue;
                }
                if envelope.payload.conversation_id != conversation_id
                    || envelope.payload.recipient.id != recipient_profile_did
                    || payload.text != text
                {
                    return Err(DirectApiError::IntentConflict.into());
                }
                let hash = collaboration_message_envelope_sha256(&bytes);
                if envelope.payload.expires_at <= now
                    && !state
                        .receipts
                        .iter()
                        .any(|receipt| receipt.message_envelope_sha256 == hash)
                {
                    return Err(DirectApiError::RetryExpired.into());
                }
                return Ok(bytes);
            }
            if retry_existing {
                return Err(DirectApiError::RetryUnavailable.into());
            }
            // A stop may have left only the order for this request.
            if notes.waiting.iter().any(|note| {
                note.request_id == request_id && note.conversation_id != conversation_id
            }) {
                return Err(DirectApiError::IntentConflict.into());
            }
            let recorded_at = self.next_line(state, now)?;
            let at = waiting::second_for_older_homes(state, conversation_id, now)?;
            let bytes = prepare(at)?;
            self.validate_persisted_message(&bytes, false)?;
            state.messages.push(StoredMessage {
                envelope: encode(&bytes),
                incoming: false,
                recorded_at,
            });
            self.prune_for_capacity(
                state,
                conversation_id,
                now,
                MAX_DIRECT_MESSAGES,
                MAX_DIRECT_MESSAGE_STATE_BYTES,
            )?;
            // Only the waiting list goes on after a day, and only it delivers
            // replies and files. Save the order before the message becomes
            // visible, under the mutation lock.
            self.note_waiting(notes::Waiting {
                request_id: request_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                written_at: at,
                needs_newer_home: false,
                behind: None,
            })?;
            Ok(bytes)
        })
        .map_err(|error| {
            error
                .downcast_ref::<DirectApiError>()
                .copied()
                .unwrap_or(DirectApiError::Internal)
        })
    }

    /// Makes room when the store is full. Every conversation has an equal
    /// share, and `growing` gives up its own messages once it is over its
    /// share. Below it, or when none of its own may go yet, the room comes
    /// from the fullest other conversation. One contact's messages that may
    /// not go yet are at most a part of the store (`LIVE_INCOMING_STORE_PARTS`).
    fn prune_for_capacity(
        &self,
        state: &mut DirectMessageState,
        growing: &str,
        now: u64,
        max_messages: usize,
        max_bytes: usize,
    ) -> anyhow::Result<()> {
        self.validate_state_integrity(state)?;
        let mut notes = None;
        while state.messages.len() > max_messages
            || state.receipts.len() > max_messages
            || serde_json::to_vec(state)?.len() > max_bytes
        {
            // Terminal means the Runtime will never act on the record again:
            // the envelope's TTL (plus skew) has passed, so retry_pending has
            // stopped re-delivering and the read model reports it expired.
            // Settled pairs go first — message plus receipt, fully closed.
            // Abandoned records — expired with no receipt, the shape a peer
            // that never acknowledges produces — are terminal too; before they
            // were prunable, one dead contact could fill the store until every
            // write failed, wedging healthy conversations with it.
            let mut conversations = BTreeMap::<String, ConversationUse>::new();
            for (index, entry) in state.messages.iter().enumerate() {
                let (hash, message) = stored_message(entry)?;
                let receipt = state
                    .receipts
                    .iter()
                    .find(|receipt| receipt.message_envelope_sha256 == hash);
                let held = conversations
                    .entry(message.conversation_id.clone())
                    .or_default();
                held.messages += 1;
                held.bytes +=
                    entry.envelope.len() + receipt.map_or(0, |receipt| receipt.envelope.len());
                // Home still delivers a message that waits for a friend's Home.
                // Notes that cannot be read do not say that it stopped waiting.
                let waits = !entry.incoming && receipt.is_none() && {
                    let request_id = DirectMessageContent::of(&message)?.request_id;
                    let notes = notes.get_or_insert_with(|| self.notes().ok());
                    notes.as_ref().is_none_or(|notes| notes.waits(&request_id))
                };
                if !waits && terminal(&message, now) {
                    let candidate = (receipt.is_none(), entry.recorded_at, hash, index);
                    if held
                        .oldest
                        .as_ref()
                        .is_none_or(|oldest| candidate < *oldest)
                    {
                        held.oldest = Some(candidate);
                    }
                }
            }
            let share = max_messages.saturating_mul(max_bytes) / conversations.len().max(1);
            let used = |held: &ConversationUse| {
                held.messages
                    .saturating_mul(max_bytes)
                    .max(held.bytes.saturating_mul(max_messages))
            };
            let own = conversations.remove(growing).unwrap_or_default();
            let over_share = used(&own) > share;
            let fullest_other = conversations
                .into_values()
                .filter(|held| held.oldest.is_some())
                .max_by_key(used)
                .and_then(|held| held.oldest);
            let candidate = if over_share {
                own.oldest.or(fullest_other)
            } else {
                fullest_other.or(own.oldest)
            };
            let Some((_, _, hash, index)) = candidate else {
                // Every record is still live: unexpired envelopes the Runtime
                // is actively retrying or may still receive. Refusing the
                // write is honest backpressure, not a wedge.
                anyhow::bail!("direct message store has no safely prunable terminal record");
            };
            state.messages.remove(index);
            state
                .receipts
                .retain(|receipt| receipt.message_envelope_sha256 != hash);
        }
        Ok(())
    }

    pub(crate) fn persist_receipt(
        &self,
        message_hash: &str,
        receipt_bytes: &[u8],
        now: u64,
    ) -> anyhow::Result<bool> {
        self.persist_receipt_with_limits(
            message_hash,
            receipt_bytes,
            now,
            MAX_DIRECT_MESSAGES,
            MAX_DIRECT_MESSAGE_STATE_BYTES,
        )
    }

    fn persist_receipt_with_limits(
        &self,
        message_hash: &str,
        receipt_bytes: &[u8],
        now: u64,
        max_messages: usize,
        max_bytes: usize,
    ) -> anyhow::Result<bool> {
        self.mutate(|state| {
            let message = state
                .messages
                .iter()
                .find(|entry| {
                    decode(&entry.envelope, "direct message")
                        .ok()
                        .is_some_and(|bytes| {
                            collaboration_message_envelope_sha256(&bytes) == message_hash
                        })
                })
                .ok_or_else(|| anyhow::anyhow!("direct message receipt has no durable message"))?;
            let message = crate::collaboration_protocol::verify_stored_collaboration_message(
                &decode(&message.envelope, "direct message")?,
                &self.network,
                "chat",
            )?;
            crate::collaboration_protocol::verify_stored_collaboration_acceptance_receipt(
                receipt_bytes,
                &message,
            )?;
            if let Some(existing) = state
                .receipts
                .iter()
                .find(|entry| entry.message_envelope_sha256 == message_hash)
            {
                if decode(&existing.envelope, "direct receipt")? != receipt_bytes {
                    anyhow::bail!("direct message receipt conflicts with durable receipt");
                }
                return Ok(false);
            }
            state.receipts.push(StoredReceipt {
                message_envelope_sha256: message_hash.to_string(),
                envelope: encode(receipt_bytes),
            });
            let growing = &message.envelope().payload.conversation_id;
            self.prune_for_capacity(state, growing, now, max_messages, max_bytes)?;
            Ok(true)
        })
    }

    fn validate_persisted_message(
        &self,
        bytes: &[u8],
        incoming: bool,
    ) -> anyhow::Result<CollaborationMessage> {
        let message = crate::collaboration_protocol::verify_stored_collaboration_message(
            bytes,
            &self.network,
            "chat",
        )?;
        DirectMessageContent::of(&message.envelope().payload)?;
        if message.envelope().payload.payload_type != DIRECT_MESSAGE_PAYLOAD_TYPE
            || message.envelope().payload.recipient.kind != CollaborationRecipientKind::Profile
        {
            anyhow::bail!("direct message payload is invalid");
        }
        if (incoming
            && message.envelope().payload.recipient.id != self.local_profile.document().profile_did)
            || (!incoming
                && message.envelope().payload.sender_profile_did
                    != self.local_profile.document().profile_did)
        {
            anyhow::bail!("direct message direction does not match the local Profile");
        }
        Ok(message.envelope().payload.clone())
    }

    /// All that `validate_state_integrity` looks at: the bytes of both files, the network
    /// and the Profile.
    fn store_name(&self, plain: Option<&[u8]>, newer: Option<&[u8]>) -> checked::Name {
        checked::name_of(&[
            b"store",
            self.network.profile().network_id.as_bytes(),
            self.local_profile.document().profile_did.as_bytes(),
            plain.unwrap_or_default(),
            newer.unwrap_or_default(),
        ])
    }

    /// The check of one stored message by itself: its signature, its form, its
    /// network and its text. Unchanged bytes pass it once.
    fn checked_message(&self, bytes: &[u8]) -> anyhow::Result<Arc<checked::CheckedMessage>> {
        let network = self.network.profile().network_id.as_bytes();
        checked::message(checked::name_of(&[b"message", network, bytes]), || {
            let message = self.verify_stored_message(bytes)?;
            if message.envelope().payload.payload_type != DIRECT_MESSAGE_PAYLOAD_TYPE {
                anyhow::bail!("stored direct message has an invalid payload type");
            }
            DirectMessageContent::of(&message.envelope().payload)
                .context("invalid stored direct message payload")?;
            Ok(checked::CheckedMessage {
                message_id: message.envelope().payload.message_id.clone(),
                nonce: message.envelope().payload.nonce.clone(),
                envelope_sha256: message.envelope_sha256().to_string(),
            })
        })
    }

    fn validate_state_integrity(&self, state: &DirectMessageState) -> anyhow::Result<()> {
        if state.schema != DIRECT_MESSAGE_STATE_SCHEMA
            || state.network_id != self.network.profile().network_id
            || state.local_profile_did != self.local_profile.document().profile_did
        {
            anyhow::bail!("direct message store binding or schema mismatch");
        }
        let mut identities = checked::Identities::default();
        let mut messages = HashMap::new();
        let mut receipt_messages = std::collections::HashSet::new();
        for entry in &state.messages {
            let bytes = decode(&entry.envelope, "direct message")?;
            let message = self.checked_message(&bytes)?;
            if !identities.is_new(&message) {
                anyhow::bail!("stored direct message conflicts with an existing message identity");
            }
            messages.insert(message.envelope_sha256.clone(), bytes);
        }
        for receipt in &state.receipts {
            if !receipt_messages.insert(&receipt.message_envelope_sha256) {
                anyhow::bail!("stored direct receipt conflicts with an existing receipt");
            }
            let message = messages
                .get(&receipt.message_envelope_sha256)
                .ok_or_else(|| anyhow::anyhow!("stored direct receipt has no message"))?;
            let bytes = decode(&receipt.envelope, "direct receipt")?;
            let network = self.network.profile().network_id.as_bytes();
            checked::receipt(
                checked::name_of(&[b"receipt", network, message, &bytes]),
                || {
                    let message = self.verify_stored_message(message)?;
                    #[cfg(test)]
                    STORED_SIGNATURE_CHECKS.with(|checks| checks.set(checks.get() + 1));
                    crate::collaboration_protocol::verify_stored_collaboration_acceptance_receipt(
                        &bytes, &message,
                    )?;
                    Ok::<_, anyhow::Error>(())
                },
            )?;
        }
        Ok(())
    }

    fn verify_stored_message(&self, bytes: &[u8]) -> anyhow::Result<VerifiedCollaborationMessage> {
        #[cfg(test)]
        STORED_SIGNATURE_CHECKS.with(|checks| checks.set(checks.get() + 1));
        crate::collaboration_protocol::verify_stored_collaboration_message(
            bytes,
            &self.network,
            "chat",
        )
    }
}

/// One of the two files as it was read. Bytes that passed all checks before
/// are not written again to compare them.
fn part_of(bytes: &[u8], schema: &str, checked: bool) -> anyhow::Result<DirectMessageState> {
    if bytes.len() > MAX_DIRECT_MESSAGE_STATE_BYTES {
        anyhow::bail!("direct message store exceeds its byte limit");
    }
    let mut state: DirectMessageState =
        serde_json::from_slice(bytes).context("invalid direct message store")?;
    if !checked && serde_json::to_vec(&state)? != bytes {
        anyhow::bail!("direct message store is not canonical JSON");
    }
    if state.schema != schema {
        anyhow::bail!("direct message store binding or schema mismatch");
    }
    state.schema = DIRECT_MESSAGE_STATE_SCHEMA.to_string();
    Ok(state)
}

/// The bytes on disk that a change starts from.
struct StoredParts {
    plain: Option<Vec<u8>>,
    newer: Option<Vec<u8>>,
    /// The envelopes in the file of the newer form.
    newer_messages: BTreeSet<String>,
}

/// The time of a message. Home may sign one that waits again: then it is still
/// the time at which the person wrote it. The number of the line only stands in
/// where the new envelope does not say that time, as one for an older Home.
fn time_of(
    incoming: bool,
    recorded_at: u64,
    content: &DirectMessageContent,
    signed_at: u64,
) -> u64 {
    if incoming {
        content.stands_at(signed_at)
    } else {
        content.written_at.unwrap_or(signed_at).min(recorded_at)
    }
}

/// Where a message stands: the second, the record that came to this place, and
/// the time of writing. The last counts only among a friend's messages that
/// share the first two.
type Place = (u64, usize, u64);

/// A message that came later than this after its writing had to wait. Released
/// Homes try again after 15 seconds.
const CAME_AT_ONCE_SECS: u64 = 10;

/// What two clocks showed counts for as long. Computers put their clocks right
/// seldom, and hardly by more than some seconds, so five minutes are safe enough.
const CLOCKS_STAY_SECS: u64 = 5 * 60;

/// A chat stands in the order in which this Home saved it. No clock counts, but
/// among a friend's own words: released Homes send what waited in any order.
///
/// Lines from before that rule keep the order that they had. It compares prompt
/// messages on this Home's clock and keeps their record positions too: two words
/// can arrive in one second with a photo due between them.
#[derive(Default)]
struct MessageOrder<'a> {
    /// What the friend wrote since this person's last words, by its time.
    run: HashMap<&'a str, BTreeMap<u64, Place>>,
    /// The friend's messages of the last five minutes: when each came, and by how many
    /// seconds that was before it was written. No message does that, so this Home's
    /// clock was behind the friend's by as much. The largest stands first, and
    /// after it only what came later.
    behind: HashMap<&'a str, Vec<(u64, u64)>>,
    positions: HashMap<(&'a str, u64), Place>,
    /// For each time at which the friend wrote: the first and the last place
    /// that something has which they wrote then. Later writing never stands
    /// higher.
    written: HashMap<&'a str, BTreeMap<u64, (Place, Place)>>,
    next: usize,
}

impl<'a> MessageOrder<'a> {
    fn key(
        &mut self,
        conversation: &'a str,
        incoming: bool,
        at: u64,
        saved: Saved,
        content: &DirectMessageContent,
    ) -> Place {
        let index = self.next;
        self.next += 1;
        let recorded_at = match saved {
            Saved::ByTheClock(at) | Saved::InOrder(at) => at,
        };
        if saved == Saved::InOrder(recorded_at) {
            let mut key = (u64::MAX, index, at);
            if !incoming {
                self.run.remove(conversation);
                return key;
            }
            let run = self.run.entry(conversation).or_default();
            let early = at.saturating_sub(recorded_at);
            let shown = self.behind.entry(conversation).or_default();
            shown
                .retain(|(came, by)| *by > early && came.abs_diff(recorded_at) <= CLOCKS_STAY_SECS);
            shown.push((recorded_at, early));
            let waited = content.written_at.is_some()
                || at.saturating_add(CAME_AT_ONCE_SECS) < recorded_at.saturating_add(shown[0].1);
            // Above all that was written later, not only the next: the friend's clock
            // may have gone back among them.
            let later = run.range((Bound::Excluded(at), Bound::Unbounded));
            if let Some(first) = later.map(|(_, place)| *place).min().filter(|_| waited) {
                key = key.min((first.0, first.1, at));
            }
            let first = run.entry(at).or_insert(key);
            *first = key.min(*first);
            return key;
        }
        if incoming {
            // A delayed message shares the place of the words it follows.
            // The stable sort and the preview both put the later record last.
            if let Some(place) = content.place {
                return self
                    .positions
                    .get(&(conversation, place))
                    .copied()
                    .unwrap_or((at, index, at));
            }
            let prompt = content.written_at.is_none()
                && at.abs_diff(recorded_at) <= MAX_COLLABORATION_CLOCK_SKEW_SECS;
            // What waited comes in any order, one message still prompt and another
            // not. Each stands behind what the friend wrote before it, and before
            // what they wrote after it, whichever came first.
            let written = self.written.entry(conversation).or_default();
            let own = if prompt { recorded_at } else { at };
            let before = written.range(..=at).next_back();
            let after = written.range((Bound::Excluded(at), Bound::Unbounded));
            let mut key = (own, index, at);
            if let Some((_, (_, last))) = before {
                key.0 = key.0.max(last.0);
            }
            if let Some((_, (first, _))) = after.into_iter().next() {
                key = key.min((first.0, first.1, at));
            }
            let places = written.entry(at).or_insert((key, key));
            places.1 = places.1.max(key);
            if prompt {
                self.positions.insert((conversation, at), key);
            }
            return key;
        }
        (at, index, at)
    }
}

fn content_of(entry: &StoredMessage) -> anyhow::Result<DirectMessageContent> {
    DirectMessageContent::of(&stored_message(entry)?.1)
}

/// Both files as one list, in the order in which the messages came and went.
/// No two lines that were saved in order have the same number. Of older ones of
/// the same second, those of the plain file come first.
fn joined(
    mut plain: DirectMessageState,
    mut newer: DirectMessageState,
) -> anyhow::Result<DirectMessageState> {
    if plain.network_id != newer.network_id || plain.local_profile_did != newer.local_profile_did {
        anyhow::bail!("direct message store binding or schema mismatch");
    }
    let mut moved = BTreeSet::new();
    for entry in newer.messages.iter().filter(|entry| !entry.incoming) {
        moved.insert(content_of(entry)?.request_id);
    }
    if !moved.is_empty() {
        let mut gone = BTreeSet::new();
        let mut kept = Vec::with_capacity(plain.messages.len());
        for entry in plain.messages {
            if !entry.incoming && moved.contains(&content_of(&entry)?.request_id) {
                gone.insert(stored_message(&entry)?.0);
            } else {
                kept.push(entry);
            }
        }
        plain.messages = kept;
        plain
            .receipts
            .retain(|receipt| !gone.contains(&receipt.message_envelope_sha256));
    }
    let mut messages = Vec::with_capacity(plain.messages.len() + newer.messages.len());
    let mut later = newer.messages.into_iter().peekable();
    for entry in plain.messages {
        while let Some(earlier) = later.next_if(|other| other.recorded_at < entry.recorded_at) {
            messages.push(earlier);
        }
        messages.push(entry);
    }
    messages.extend(later);
    plain.messages = messages;
    plain.receipts.append(&mut newer.receipts);
    Ok(plain)
}

/// The two files again: what every released Home reads, and the rest.
fn parted(state: DirectMessageState) -> anyhow::Result<(DirectMessageState, DirectMessageState)> {
    let mut plain = DirectMessageState {
        messages: Vec::new(),
        receipts: Vec::new(),
        ..state
    };
    let mut newer = DirectMessageState {
        schema: NEWER_MESSAGE_STATE_SCHEMA.to_string(),
        ..plain.clone()
    };
    let mut newer_messages = BTreeSet::new();
    for entry in state.messages {
        if content_of(&entry)?.needs_newer_home() {
            newer_messages.insert(stored_message(&entry)?.0);
            newer.messages.push(entry);
        } else {
            plain.messages.push(entry);
        }
    }
    (newer.receipts, plain.receipts) = state
        .receipts
        .into_iter()
        .partition(|receipt| newer_messages.contains(&receipt.message_envelope_sha256));
    Ok((plain, newer))
}

impl CollaborationDirectMessageService {
    fn compare_registered_profile(
        existing: &VerifiedCollaborationProfileDocument,
        incoming: &VerifiedCollaborationProfileDocument,
    ) -> anyhow::Result<std::cmp::Ordering> {
        let ordering = incoming
            .document()
            .revision
            .cmp(&existing.document().revision);
        if ordering == std::cmp::Ordering::Less {
            anyhow::bail!("direct message context Profile revision is stale");
        }
        if ordering == std::cmp::Ordering::Equal
            && crate::collaboration_discovery_runtime::signed_profile_bytes(incoming)?
                != crate::collaboration_discovery_runtime::signed_profile_bytes(existing)?
        {
            anyhow::bail!("direct message context Profile revision conflicts");
        }
        Ok(ordering)
    }

    #[cfg(test)]
    pub(crate) fn context_snapshot_for_test(&self) -> serde_json::Value {
        let Ok(contexts) = self.inner.contexts.lock() else {
            return serde_json::Value::String("poisoned".to_string());
        };
        serde_json::Value::Array(
            contexts
                .iter()
                .map(|(key, context)| {
                    let authority = match &context.authority {
                        DirectContextAuthority::Session {
                            session_id,
                            proof_binding_id,
                            grant_id,
                        } => serde_json::json!({
                            "kind": "session",
                            "session_id": session_id,
                            "proof_binding_id": proof_binding_id,
                            "grant_id": grant_id,
                        }),
                        DirectContextAuthority::RuntimeOwned { proof_binding_id } => {
                            serde_json::json!({
                                "kind": "runtime_owned",
                                "proof_binding_id": proof_binding_id,
                            })
                        }
                        #[cfg(all(test, unix))]
                        DirectContextAuthority::VerifiedForTest => {
                            serde_json::json!({ "kind": "verified_for_test" })
                        }
                    };
                    let profile_bytes = serde_json::to_vec(context.profile.signed_envelope())
                        .expect("verified direct-message Profile must serialize");
                    serde_json::json!({
                        "key": key,
                        "profile_did": context.profile.document().profile_did,
                        "profile_revision": context.profile.document().revision,
                        "profile_hash": format!(
                            "sha256:{}",
                            hex::encode(<sha2::Sha256 as sha2::Digest>::digest(profile_bytes))
                        ),
                        "authority": authority,
                    })
                })
                .collect(),
        )
    }

    pub(crate) async fn new(
        signing_key: impl Into<DidSigner>,
        network: VerifiedCollaborationNetworkProfile,
        registry: Arc<ProviderRegistry>,
    ) -> anyhow::Result<Self> {
        let inner = Arc::new(DirectServiceInner {
            signing_key: signing_key.into(),
            network,
            registry: crate::collaboration_delivery::DeliveryRegistry::new(&registry),
            contexts: Mutex::new(BTreeMap::new()),
            recovered_roots: Mutex::new(BTreeSet::new()),
            retry_offsets: Mutex::new(BTreeMap::new()),
            failure_warning: Mutex::new(None),
            delivery_issues: Mutex::new(BTreeMap::new()),
            app_inboxes: Mutex::new(BTreeMap::new()),
            #[cfg(unix)]
            commands: OnceLock::new(),
            numbers: Mutex::default(),
            waiting: Mutex::default(),
            app_calls: Mutex::new(BTreeMap::new()),
        });
        let provider: Arc<dyn Provider> = Arc::new(CollaborationDirectMessageProvider {
            inner: inner.clone(),
        });
        register_builtin(&registry, "collaboration-direct", provider.clone()).await?;
        registry
            .register_sub_provider(DIRECT_MESSAGE_PROVIDER_SCHEME, provider)
            .await?;
        Ok(Self { inner })
    }

    pub(crate) fn register_context(
        &self,
        contact_store: Arc<crate::collaboration_contact_store::CollaborationContactStore>,
        profile: VerifiedCollaborationProfileDocument,
        session_id: &str,
        proof_binding_id: Option<&str>,
        grant_id: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        if contact_store.local_profile_did() != profile.document().profile_did {
            anyhow::bail!("direct message Profile does not match the contact store");
        }
        crate::collaboration_discovery_runtime::ensure_sync_context_authorized(
            contact_store.as_ref(),
            &profile,
            contact_store.principal_id(),
            session_id,
            proof_binding_id,
            grant_id,
            now,
        )?;
        // This validated Home session proves the durable owner and Profile.
        // Keep receiving under that proof; the send API and sync worker check
        // their own session authority before acting on the person's behalf.
        self.register_runtime_owned_context(
            contact_store,
            profile,
            proof_binding_id.ok_or_else(|| {
                anyhow::anyhow!("direct message context requires a proof binding")
            })?,
        )
    }

    /// Register the receiving side for a Home's owner without a session.
    ///
    /// A Home that is running is reachable. Delivery used to require the
    /// recipient to have registered a context from a signed-in browser, so a
    /// running Home with no tab open refused messages from contacts it had
    /// already accepted, and the sender's queue only drained once the
    /// recipient opened Chat. The envelope is still verified and still has
    /// to come from an accepted contact; only the browser session is gone.
    pub(crate) fn register_runtime_owned_context(
        &self,
        contact_store: Arc<crate::collaboration_contact_store::CollaborationContactStore>,
        profile: VerifiedCollaborationProfileDocument,
        proof_binding_id: &str,
    ) -> anyhow::Result<()> {
        if contact_store.local_profile_did() != profile.document().profile_did {
            anyhow::bail!("direct message Profile does not match the contact store");
        }
        let message_store = Arc::new(DirectMessageStore::new(
            contact_store.data_root(),
            contact_store.principal_id(),
            contact_store.localhost_root(),
            self.inner.network.clone(),
            profile.clone(),
            contact_store.local_device_did(),
        )?);
        let key = profile.document().profile_did.clone();
        let mut contexts = self
            .inner
            .contexts
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message context lock is poisoned"))?;
        crate::collaboration_discovery_runtime::ensure_recovered_profile_not_ahead_of_disk(
            &self.inner.recovered_roots,
            contact_store.as_ref(),
            &profile,
        )?;
        if !contexts.contains_key(&key) && contexts.len() >= MAX_DIRECT_CONTEXTS {
            contexts.retain(|_, context| {
                !matches!(
                    &context.authority,
                    DirectContextAuthority::RuntimeOwned { proof_binding_id }
                        if account_is_removed(&context.contact_store, proof_binding_id)
                )
            });
        }
        if !contexts.contains_key(&key) && contexts.len() >= MAX_DIRECT_CONTEXTS {
            anyhow::bail!("direct message context limit reached");
        }
        // Profile refresh and browser registration both keep this receiving
        // context Runtime-owned. The current durable proof is rechecked on
        // every receive; browser sign-out only ends the sender's authority.
        if let Some(existing) = contexts.get_mut(&key) {
            Self::compare_registered_profile(&existing.profile, &profile)?;
            #[cfg(all(test, unix))]
            if matches!(existing.authority, DirectContextAuthority::VerifiedForTest) {
                if profile.document().revision > existing.profile.document().revision {
                    existing.contact_store = contact_store;
                    existing.message_store = message_store;
                    existing.profile = profile;
                }
                return Ok(());
            }
        }
        crate::sealed::call::receives(&contact_store);
        #[cfg(unix)]
        let person = key.clone();
        contexts.insert(
            key,
            DirectContext {
                contact_store,
                message_store,
                profile,
                authority: DirectContextAuthority::RuntimeOwned {
                    proof_binding_id: proof_binding_id.to_string(),
                },
            },
        );
        drop(contexts);
        #[cfg(unix)]
        self.person_here(&person);
        Ok(())
    }

    /// Owner recovery replaces only this root's cached receiving authority.
    pub(crate) fn forget_owner_contexts_for_recovery(
        &self,
        data_dir: &std::path::Path,
        principal_id: &str,
        localhost_root: &str,
    ) -> anyhow::Result<()> {
        let mut contexts = self
            .inner
            .contexts
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message context lock is poisoned"))?;
        crate::collaboration_discovery_runtime::mark_recovered_profile_root(
            &self.inner.recovered_roots,
            data_dir,
            principal_id,
            localhost_root,
        )?;
        contexts.retain(|_person, context| {
            let store = &context.contact_store;
            let kept = store.data_root() != data_dir
                || store.principal_id() != principal_id
                || store.localhost_root() != localhost_root;
            #[cfg(unix)]
            if !kept {
                self.person_away(_person);
            }
            kept
        });
        Ok(())
    }

    #[cfg(all(test, unix))]
    pub(crate) fn register_verified_context_for_test(
        &self,
        contact_store: Arc<crate::collaboration_contact_store::CollaborationContactStore>,
        profile: VerifiedCollaborationProfileDocument,
    ) -> anyhow::Result<()> {
        if contact_store.local_profile_did() != profile.document().profile_did {
            anyhow::bail!("direct message Profile does not match the contact store");
        }
        let message_store = Arc::new(DirectMessageStore::new(
            contact_store.data_root(),
            contact_store.principal_id(),
            contact_store.localhost_root(),
            self.inner.network.clone(),
            profile.clone(),
            contact_store.local_device_did(),
        )?);
        let key = profile.document().profile_did.clone();
        let mut contexts = self
            .inner
            .contexts
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message context lock is poisoned"))?;
        if !contexts.contains_key(&key) && contexts.len() >= MAX_DIRECT_CONTEXTS {
            anyhow::bail!("direct message context limit reached");
        }
        crate::sealed::call::receives(&contact_store);
        contexts.insert(
            key,
            DirectContext {
                contact_store,
                message_store,
                profile,
                authority: DirectContextAuthority::VerifiedForTest,
            },
        );
        Ok(())
    }

    #[cfg(all(test, unix))]
    pub(crate) fn persist_outgoing_for_test(
        &self,
        local_profile_did: &str,
        request_id: &str,
        conversation_id: &str,
        recipient_profile_did: &str,
        text: &str,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let context = self.context(local_profile_did, now)?;
        let envelope = prepare_direct_message(
            &self.inner.signing_key,
            &self.inner.network,
            &context.profile,
            DirectMessageIntent {
                request_id,
                conversation_id,
                recipient_profile_did,
                text,
            },
            now,
        )?;
        context
            .message_store
            .persist_message(&envelope, false, now)?;
        Ok(envelope)
    }

    /// The other Home's message arrives, as its connection would bring it.
    #[cfg(all(test, unix))]
    pub(crate) fn receive_for_test(
        &self,
        envelope: &[u8],
        source_endpoint_did: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        self.receive(envelope, source_endpoint_did, now).map(drop)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn records_for_test(
        &self,
        local_profile_did: &str,
        now: u64,
    ) -> anyhow::Result<Vec<DirectMessageRecord>> {
        self.context(local_profile_did, now)?
            .message_store
            .records()
    }

    /// What a stop leaves behind: the mark of a message that is not here.
    #[cfg(all(test, unix))]
    pub(crate) fn mark_alone_for_test(
        &self,
        local_profile_did: &str,
        conversation_id: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        self.context(local_profile_did, now)?
            .message_store
            .note_unread(conversation_id, "not-here", "", false)
            .map(drop)
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn send_text(
        &self,
        local_profile_did: &str,
        request_id: &str,
        conversation_id: &str,
        text: &str,
        now: u64,
    ) -> Result<DirectDeliveryStatus, DirectApiError> {
        validate_direct_send_request(request_id, conversation_id, text)?;
        let context = self
            .context(local_profile_did, now)
            .map_err(|_| DirectApiError::Authority)?;
        self.send_text_with_context(&context, request_id, conversation_id, text, false, now)
            .await
    }

    pub(crate) async fn send_text_authorized(
        &self,
        authority: DirectSendAuthority<'_>,
        intent: DirectSendIntent<'_>,
    ) -> Result<DirectDeliveryStatus, DirectApiError> {
        validate_direct_send_request(intent.request_id, intent.conversation_id, intent.text)?;
        self.send_authorized(authority, intent, waiting::DirectExtras::default())
            .await
    }

    /// A message with what the person put to it. Words alone are not needed
    /// when there is a file.
    pub(crate) async fn send_authorized(
        &self,
        authority: DirectSendAuthority<'_>,
        intent: DirectSendIntent<'_>,
        extras: waiting::DirectExtras<'_>,
    ) -> Result<DirectDeliveryStatus, DirectApiError> {
        crate::collaboration_discovery_runtime::ensure_direct_context_authorized(
            authority.contact_store.as_ref(),
            &authority.profile,
            authority.contact_store.principal_id(),
            authority.session_id,
            authority.proof_binding_id,
            authority.grant_id,
            authority.authority_app,
            intent.now,
        )
        .map_err(|_| DirectApiError::Authority)?;
        let message_store = Arc::new(
            DirectMessageStore::new(
                authority.contact_store.data_root(),
                authority.contact_store.principal_id(),
                authority.contact_store.localhost_root(),
                self.inner.network.clone(),
                authority.profile.clone(),
                authority.contact_store.local_device_did(),
            )
            .map_err(|_| DirectApiError::Internal)?,
        );
        let context = DirectContext {
            contact_store: authority.contact_store,
            message_store,
            profile: authority.profile,
            authority: DirectContextAuthority::Session {
                session_id: authority.session_id.to_string(),
                proof_binding_id: authority.proof_binding_id.map(ToOwned::to_owned),
                grant_id: authority.grant_id.to_string(),
            },
        };
        self.send_with_context(&context, intent, extras).await
    }

    #[cfg(all(test, unix))]
    async fn send_text_with_context(
        &self,
        context: &DirectContext,
        request_id: &str,
        conversation_id: &str,
        text: &str,
        retry_existing: bool,
        now: u64,
    ) -> Result<DirectDeliveryStatus, DirectApiError> {
        let contact = context
            .contact_store
            .snapshot()
            .map_err(|_| DirectApiError::Internal)?
            .contacts()
            .iter()
            .find(|contact| contact.conversation_id() == conversation_id)
            .cloned()
            .ok_or(DirectApiError::ForbiddenConversation)?;
        let bytes = context.message_store.claim_outgoing_intent(
            DirectMessageIntent {
                request_id,
                conversation_id,
                recipient_profile_did: contact.remote_profile_did(),
                text,
            },
            retry_existing,
            now,
            |_| {
                prepare_direct_message(
                    &self.inner.signing_key,
                    &self.inner.network,
                    &context.profile,
                    DirectMessageIntent {
                        request_id,
                        conversation_id,
                        recipient_profile_did: contact.remote_profile_did(),
                        text,
                    },
                    now,
                )
            },
        )?;
        // As a Home from before did it, which kept no order for one try.
        context
            .message_store
            .note_arrived(request_id)
            .map_err(|_| DirectApiError::Internal)?;
        self.deliver(context, &bytes, contact.remote_presence_device_did(), now)
            .await
            .map_err(|_| DirectApiError::Internal)
    }

    /// The messages of all conversations, read once for the whole list.
    pub(crate) fn messages_of_the_list(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
    ) -> anyhow::Result<Vec<ListedMessage>> {
        let store = DirectMessageStore::new(
            contact_store.data_root(),
            contact_store.principal_id(),
            contact_store.localhost_root(),
            self.inner.network.clone(),
            profile.clone(),
            contact_store.local_device_did(),
        )?;
        let notes = store.notes_or_none();
        let read = store.records()?.into_iter().map(|record| {
            let envelope: SignedCollaborationMessage =
                serde_json::from_slice(&record.envelope_bytes)?;
            let message = &envelope.payload;
            let deleted = DirectMessageContent::of(message).is_ok_and(|content| {
                notes.is_deleted(&message.conversation_id, &content, record.incoming)
            });
            Ok(ListedMessage {
                envelope,
                record,
                deleted,
            })
        });
        read.collect()
    }

    /// The order a person sees: the newest message first, ended conversations
    /// last. Messages that cannot be read take nothing off the list.
    pub(crate) fn sort_newest_first(
        conversations: &mut [DirectConversationSummary],
        messages: &[ListedMessage],
    ) {
        // When the newest message of each conversation was recorded here.
        let mut newest = BTreeMap::<&str, u64>::new();
        for ListedMessage {
            envelope, record, ..
        } in messages
        {
            let recorded = newest.entry(&envelope.payload.conversation_id).or_default();
            *recorded = record.recorded_at.max(*recorded);
        }
        conversations.sort_by_cached_key(|conversation| {
            let recorded = newest.get(conversation.conversation_id.as_str());
            (
                conversation.removed,
                std::cmp::Reverse(recorded.copied()),
                conversation.display_name.to_lowercase(),
            )
        });
    }

    /// Puts the newest message into each of `conversations`. They come from
    /// [`Self::conversation_summaries`], so this person may read all of them.
    pub(crate) fn add_last_messages(
        conversations: &mut [DirectConversationSummary],
        messages: Vec<ListedMessage>,
    ) -> Result<(), DirectApiError> {
        let mut order = MessageOrder::default();
        for ListedMessage {
            envelope,
            record,
            deleted,
        } in &messages
        {
            let message = &envelope.payload;
            let row = conversations.iter_mut();
            let mut row = row.filter(|row| row.conversation_id == message.conversation_id);
            let Some(conversation) = row.next().filter(|_| !*deleted) else {
                continue;
            };
            let content =
                DirectMessageContent::of(message).map_err(|_| DirectApiError::Internal)?;
            let created_at = time_of(
                record.incoming,
                record.recorded_at,
                &content,
                message.created_at,
            );
            let order_at = order.key(
                &message.conversation_id,
                record.incoming,
                created_at,
                record.saved,
                &content,
            );
            // Of two messages of one second the later record is the newer one.
            if conversation
                .last
                .as_ref()
                .is_some_and(|last| last.order_at > order_at)
            {
                continue;
            }
            conversation.last = Some(DirectLastMessage {
                text: first_line_of(&content.shown_text()),
                created_at,
                outgoing: !record.incoming,
                order_at,
            });
        }
        Ok(())
    }

    /// The messages with a text that is `wanted`, from every conversation
    /// that this person may read. It goes once through what is kept. What the
    /// person deleted is not found.
    pub(crate) fn messages_with(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Vec<DirectMessageFound>, DirectApiError> {
        let names: HashMap<_, _> = self
            .conversation_summaries(contact_store)?
            .into_iter()
            .map(|conversation| (conversation.conversation_id, conversation.display_name))
            .collect();
        let store = DirectMessageStore::new(
            contact_store.data_root(),
            contact_store.principal_id(),
            contact_store.localhost_root(),
            self.inner.network.clone(),
            profile.clone(),
            contact_store.local_device_did(),
        )
        .map_err(|_| DirectApiError::Internal)?;
        let notes = store.notes_or_none();
        let mut found = Vec::new();
        for record in store.records().map_err(|_| DirectApiError::Internal)? {
            let envelope: SignedCollaborationMessage =
                serde_json::from_slice(&record.envelope_bytes)
                    .map_err(|_| DirectApiError::Internal)?;
            let message = envelope.payload;
            let Some(name) = names.get(&message.conversation_id) else {
                continue;
            };
            let content =
                DirectMessageContent::of(&message).map_err(|_| DirectApiError::Internal)?;
            let deleted = notes.is_deleted(&message.conversation_id, &content, record.incoming);
            if deleted || !wanted(&content.text) {
                continue;
            }
            found.push(DirectMessageFound {
                created_at: time_of(
                    record.incoming,
                    record.recorded_at,
                    &content,
                    message.created_at,
                ),
                message_id: message.message_id,
                conversation_id: message.conversation_id,
                display_name: name.clone(),
                incoming: record.incoming,
                text: content.text,
            });
        }
        Ok(found)
    }

    /// Why the envelope of this name did not arrive when it was tried last.
    fn delivery_issue(&self, envelope: &str) -> Option<DirectDeliveryIssue> {
        let issues = self.inner.delivery_issues.lock();
        let issues = issues.unwrap_or_else(|error| error.into_inner());
        issues.get(envelope).copied()
    }

    #[cfg(test)]
    pub(crate) fn message_summaries(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        conversation_id: &str,
        now: u64,
    ) -> Result<Vec<DirectMessageSummary>, DirectApiError> {
        self.newest_message_summaries(contact_store, profile, conversation_id, 0, now)
    }

    /// The newest messages of one conversation, oldest first: what Chat gets by
    /// itself, or `count` when the person asked for earlier ones too.
    pub(crate) fn newest_message_summaries(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        conversation_id: &str,
        count: usize,
        now: u64,
    ) -> Result<Vec<DirectMessageSummary>, DirectApiError> {
        let contacts = contact_store
            .snapshot()
            .map_err(|_| DirectApiError::Internal)?;
        let accepted = contacts
            .contacts()
            .iter()
            .chain(contacts.on_hold())
            .any(|contact| contact.conversation_id() == conversation_id);
        let removed = contacts
            .removed()
            .iter()
            .any(|removed| removed.conversation_id() == conversation_id);
        // A block ends one day, and then what waits goes on.
        let blocked = contacts
            .withheld()
            .iter()
            .any(|contact| contact.conversation_id() == conversation_id);
        let readable = accepted
            || match DECLARED_DIRECT_HISTORY_POLICY {
                DirectHistoryPolicy::ReadableAfterRemoval => removed,
            };
        if !readable {
            return Err(DirectApiError::ForbiddenConversation);
        }
        let store = DirectMessageStore::new(
            contact_store.data_root(),
            contact_store.principal_id(),
            contact_store.localhost_root(),
            self.inner.network.clone(),
            profile.clone(),
            contact_store.local_device_did(),
        )
        .map_err(|_| DirectApiError::Internal)?;
        let notes = store.notes_or_none();
        let mut messages = Vec::new();
        let mut order = MessageOrder::default();
        for record in store.records().map_err(|_| DirectApiError::Internal)? {
            let envelope: SignedCollaborationMessage =
                serde_json::from_slice(&record.envelope_bytes)
                    .map_err(|_| DirectApiError::Internal)?;
            if envelope.payload.conversation_id != conversation_id {
                continue;
            }
            let payload = DirectMessageContent::of(&envelope.payload)
                .map_err(|_| DirectApiError::Internal)?;
            if notes.is_deleted(conversation_id, &payload, record.incoming) {
                continue;
            }
            let waits = !record.incoming && (notes.unreadable || notes.waits(&payload.request_id));
            let pending = !record.incoming
                && !record.receipt_settled
                && (accepted || blocked)
                && (waits || envelope.payload.expires_at > now)
                && payload.require_text_or_file().is_ok();
            let created_at = time_of(
                record.incoming,
                record.recorded_at,
                &payload,
                envelope.payload.created_at,
            );
            let summary = DirectMessageSummary {
                message_id: envelope.payload.message_id,
                request_id: (!record.incoming).then(|| payload.request_id.clone()),
                direction: if record.incoming {
                    "incoming"
                } else {
                    "outgoing"
                },
                text: payload.shown_text(),
                created_at,
                // Chat's former page knows only the reasons of a try. That Home cannot
                // read its notes, the app of today says, see `FriendChat::shown`.
                delivery_issue: pending
                    .then(|| {
                        let envelope =
                            collaboration_message_envelope_sha256(&record.envelope_bytes);
                        self.delivery_issue(&envelope)
                    })
                    .flatten(),
                // `expired` is terminal: Home delivers this envelope no more, so
                // the product must stop saying "Sending". A settled receipt still
                // wins. Home signs waiting messages again unless the contact
                // was removed or the message was blank on an older Home.
                delivery_state: if record.incoming {
                    "received"
                } else if record.receipt_settled {
                    "receipt_settled"
                } else if pending {
                    "pending"
                } else {
                    "expired"
                },
            };
            messages.push((
                order.key(
                    conversation_id,
                    record.incoming,
                    created_at,
                    record.saved,
                    &payload,
                ),
                summary,
            ));
        }
        // The records are in the order in which messages came and went, so one that
        // came late is among the last. A stable sort keeps that order within a
        // second, so an answer stays below its question.
        let count = count.max(MAX_DIRECT_MESSAGE_READ_RECORDS);
        messages.drain(..messages.len().saturating_sub(count));
        messages.sort_by_key(|(at, _)| *at);
        Ok(messages.into_iter().map(|(_, message)| message).collect())
    }

    /// Retries only the exact durable envelopes which have not yet received a
    /// matching receipt.  It never creates replacement message identities.
    pub(crate) async fn retry_pending(
        &self,
        local_profile_did: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        let context = self.context(local_profile_did, now)?;
        let contacts = context.contact_store.snapshot()?;
        let mut pending = Vec::new();
        let records = context.message_store.records()?;
        // A stop can leave a deleted message in history. Read its deletion
        // after history, just as the writer saves it before removing the row.
        // While that cannot be read, nothing goes out: it could be the deleted one.
        let notes = context.message_store.notes()?;
        for record in records {
            if record.incoming || record.receipt_settled {
                continue;
            }
            let raw: SignedCollaborationMessage = serde_json::from_slice(&record.envelope_bytes)
                .context("invalid durable direct message")?;
            if raw.payload.created_at > now.saturating_add(30)
                || raw.payload.expires_at <= now
                || raw.payload.recipient.kind != CollaborationRecipientKind::Profile
                || !contacts.contacts().iter().any(|contact| {
                    contact.conversation_id() == raw.payload.conversation_id
                        && contact.remote_profile_did() == raw.payload.recipient.id
                })
            {
                continue;
            }
            // What waits goes out in its order, strictly one after the other, through
            // `waiting`. Legacy blanks stay in history only.
            let content = DirectMessageContent::of(&raw.payload)?;
            if notes.waits(&content.request_id) && !content.needs_newer_home() {
                self.words_wait(&raw.payload.conversation_id);
                continue;
            }
            if notes.is_deleted(&raw.payload.conversation_id, &content, false)
                || content.needs_newer_home()
                || content.require_text_or_file().is_err()
            {
                continue;
            }
            let Some(recipient) = contacts
                .contacts()
                .iter()
                .find(|contact| contact.remote_profile_did() == raw.payload.recipient.id)
                .map(|contact| contact.remote_presence_device_did().to_string())
            else {
                continue;
            };
            pending.push(crate::collaboration_delivery::DeliveryPlanItem {
                key: raw.payload.conversation_id,
                envelope: record.envelope_bytes,
                recipient_endpoint_did: recipient,
            });
        }
        // Rotate through eligible records across passes. The cursor is Runtime
        // scheduling state, while every attempted envelope remains the exact
        // protected durable claim. Filtering above happens before the budget.
        {
            let mut offsets = self
                .inner
                .retry_offsets
                .lock()
                .map_err(|_| anyhow::anyhow!("direct retry cursor lock is poisoned"))?;
            let offset = offsets.entry(local_profile_did.to_string()).or_default();
            if pending.is_empty() {
                *offset = 0;
            } else {
                let all = pending.len();
                let start = *offset % all;
                let count = all.min(4);
                *offset = (start + count) % pending.len();
                pending.rotate_left(start);
                pending.truncate(count);
                // Whose turn it is goes first, and to one friend what was written
                // first: the round can begin in the middle of what waits for them.
                let turns: Vec<_> = pending.iter().map(|item| item.key.clone()).collect();
                let mut round: Vec<_> = std::iter::zip(0.., pending).collect();
                round.sort_by_key(|(at, item)| {
                    let turn = turns.iter().position(|key| *key == item.key);
                    (turn, (at + start) % all)
                });
                pending = round.into_iter().map(|(_, item)| item).collect();
            }
        }
        // An unacknowledged message stops at its envelope lifetime and reads
        // `expired` — end-of-life is terminal and visible, never silent
        // re-delivery — so the selection above skips expired envelopes and
        // the pass below never re-mints.
        debug_assert!(matches!(
            DECLARED_DIRECT_MESSAGE_END_OF_LIFE,
            crate::collaboration_delivery::DeliveryEndOfLife::TerminalExpired
        ));
        let service = &self;
        let context = &context;
        crate::collaboration_delivery::run_bounded_delivery_pass(
            pending,
            |item| async move {
                let outcome = service
                    .deliver(context, &item.envelope, &item.recipient_endpoint_did, now)
                    .await
                    .map(|status| match status {
                        DirectDeliveryStatus::ReceiptSettled => {
                            crate::collaboration_delivery::DeliveryAttempt::Settled
                        }
                        DirectDeliveryStatus::Pending => {
                            crate::collaboration_delivery::DeliveryAttempt::Unreachable
                        }
                    });
                (item, outcome)
            },
            // Settlement is already durable before the pass sees it: deliver
            // persists the verified receipt into the message store itself.
            |_| Ok(()),
        )
        .await
    }

    fn context(&self, local_profile_did: &str, now: u64) -> anyhow::Result<DirectContext> {
        let context = self
            .inner
            .contexts
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message context lock is poisoned"))?
            .get(local_profile_did)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("direct message context is not registered"))?;
        self.revalidate_context(&context, now)?;
        Ok(context)
    }

    fn revalidate_context(&self, context: &DirectContext, now: u64) -> anyhow::Result<()> {
        match &context.authority {
            DirectContextAuthority::Session {
                session_id,
                proof_binding_id,
                grant_id,
            } => crate::collaboration_discovery_runtime::ensure_sync_context_authorized(
                context.contact_store.as_ref(),
                &context.profile,
                context.contact_store.principal_id(),
                session_id,
                proof_binding_id.as_deref(),
                grant_id,
                now,
            ),
            DirectContextAuthority::RuntimeOwned { proof_binding_id } => {
                // No session to re-check, so re-check what durably grants
                // this authority instead — and read it from disk, because
                // comparing two fields this context was built from proves
                // only that we built it, and would still say yes long
                // after the person revoked the passkey behind it.
                crate::auth::ensure_person_still_receives(
                    context.contact_store.data_root(),
                    context.contact_store.principal_id(),
                    proof_binding_id,
                )
            }
            #[cfg(all(test, unix))]
            DirectContextAuthority::VerifiedForTest => Ok(()),
        }
    }
}

struct CollaborationDirectMessageProvider {
    inner: Arc<DirectServiceInner>,
}

#[async_trait::async_trait]
impl Provider for CollaborationDirectMessageProvider {
    async fn handle(
        &self,
        _request: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "direct messages do not expose resource routes".to_string(),
        ))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec![DIRECT_MESSAGE_PROVIDER_SCHEME]
    }
    fn name(&self) -> &'static str {
        "collaboration-direct-message"
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let service = CollaborationDirectMessageService {
            inner: self.inner.clone(),
        };
        if matches!(
            request["op"].as_str(),
            Some(
                app_inbox::APP_SEND_OP
                    | app_inbox::APP_NEXT_EVENT_OP
                    | app_inbox::APP_ASKED_OP
                    | app_calls::APP_ASK_OP
                    | app_calls::APP_NEXT_CALL_OP
                    | app_calls::APP_ANSWER_OP
            )
        ) {
            return service.handle_app_call(request).await;
        }
        let mut request = request.clone();
        let object = request.as_object_mut().ok_or_else(|| {
            ProviderError::Provider("invalid direct message provider request".to_string())
        })?;
        let source_endpoint_did = validate_direct_runtime_invocation(
            object.get("_runtime_invocation"),
        )
        .map_err(|_| {
            ProviderError::Provider("invalid direct message provider invocation".to_string())
        })?;
        object.remove("_runtime_invocation");
        if object.get("op").and_then(serde_json::Value::as_str) == Some(app_inbox::APP_DELIVER_OP) {
            return Ok(service.receive_app_message(request, &source_endpoint_did));
        }
        if object.get("op").and_then(serde_json::Value::as_str) == Some(app_calls::APP_CALL_OP) {
            return Ok(service
                .receive_app_call(request, &source_endpoint_did)
                .await);
        }
        if object.get("op").and_then(serde_json::Value::as_str) == Some(app_inbox::APP_READ_OP) {
            return Ok(service.receive_app_read(request, &source_endpoint_did));
        }
        if object.get("op").and_then(serde_json::Value::as_str) == Some(app_inbox::APP_SHOWN_OP) {
            return Ok(service.receive_app_shown(request, &source_endpoint_did));
        }
        if object.get("op").and_then(serde_json::Value::as_str)
            == Some(DIRECT_ACCEPTANCE_PROVIDER_OP)
        {
            return service
                .receive_contact_acceptance(request, now_ts())
                .map(|()| serde_json::json!({ "status": "ok" }))
                .map_err(|err| {
                    tracing::debug!(error = %format!("{err:#}"), "contact acceptance rejected");
                    ProviderError::Provider("contact acceptance rejected".to_string())
                });
        }
        if object.get("op").and_then(serde_json::Value::as_str) == Some(numbers::NUMBER_ASK_OP) {
            return service
                .receive_number_ask(request, source_endpoint_did)
                .await;
        }
        if matches!(
            object.get("op").and_then(serde_json::Value::as_str),
            Some(receive::ABLE_OP | receive::FILE_PART_OP)
        ) {
            return Ok(service
                .answer_friends_home(request, &source_endpoint_did)
                .await);
        }
        let request: DirectDeliveryRequest = serde_json::from_value(request).map_err(|_| {
            ProviderError::Provider("invalid direct message provider request".to_string())
        })?;
        if request.op != DIRECT_MESSAGE_PROVIDER_OP && request.op != DIRECT_REVOCATION_PROVIDER_OP {
            return Err(ProviderError::Provider(
                "invalid direct message provider request".to_string(),
            ));
        }
        if request.message.is_empty() || request.message.len() > MAX_DIRECT_WIRE_BASE64_BYTES {
            return Err(ProviderError::Provider(
                "invalid direct message provider request".to_string(),
            ));
        }
        let bytes = decode(&request.message, "direct message").map_err(|_| {
            ProviderError::Provider("invalid direct message provider request".to_string())
        })?;
        // Both read, check and save whole files. That is no work for a thread
        // that answers everybody else.
        let receive = move || {
            if request.op == DIRECT_REVOCATION_PROVIDER_OP {
                return service
                    .receive_contact_revocation(&bytes, &source_endpoint_did, now_ts())
                    .map_err(|_| "contact revocation delivery rejected");
            }
            service
                .receive(&bytes, &source_endpoint_did, now_ts())
                .map_err(|err| {
                    // The receiving side is where a refusal is explainable; say
                    // why here or the sender only ever learns "rejected".
                    tracing::debug!(error = %err, "direct message delivery rejected");
                    "direct message delivery rejected"
                })
        };
        let receipt = tokio::task::spawn_blocking(receive)
            .await
            .unwrap_or(Err("direct message delivery rejected"))
            .map_err(|refusal| ProviderError::Provider(refusal.to_string()))?;
        let receipt = encode(&receipt);
        if receipt.len() > MAX_DIRECT_WIRE_BASE64_BYTES {
            return Err(ProviderError::Provider(
                "direct message receipt is too large".to_string(),
            ));
        }
        Ok(serde_json::to_value(DirectDeliveryResponse {
            status: "ok".to_string(),
            receipt,
        })
        .expect("direct response serializes"))
    }
}

/// True when Home's sign-in records can be read and no longer hold the person
/// this place was registered for. Records that cannot be read free no place.
pub(crate) fn account_is_removed(
    store: &crate::collaboration_contact_store::CollaborationContactStore,
    proof_binding_id: &str,
) -> bool {
    let (data_root, principal_id) = (store.data_root(), store.principal_id());
    crate::auth::ensure_person_still_receives(data_root, principal_id, proof_binding_id).is_err()
        && crate::auth::active_passkey_principals(data_root).is_ok_and(|people| {
            people
                .iter()
                .all(|person| person.principal_id != principal_id)
        })
}

fn validate_direct_runtime_invocation(value: Option<&serde_json::Value>) -> anyhow::Result<String> {
    let runtime = value
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("direct message provider invocation is missing"))?;
    // These ops share this plane; the capability must match the invoked op
    // exactly — a deliver grant is not a revoke grant.
    let op = match runtime.get("op").and_then(serde_json::Value::as_str) {
        Some(
            op @ (DIRECT_MESSAGE_PROVIDER_OP
            | DIRECT_REVOCATION_PROVIDER_OP
            | DIRECT_ACCEPTANCE_PROVIDER_OP
            | app_calls::APP_CALL_OP
            | app_inbox::APP_DELIVER_OP
            | app_inbox::APP_READ_OP
            | app_inbox::APP_SHOWN_OP
            | numbers::NUMBER_ASK_OP
            | receive::ABLE_OP
            | receive::FILE_PART_OP),
        ) => op,
        _ => anyhow::bail!("direct message provider invocation is invalid"),
    };
    let capability = format!("provider:{0}->{0}:{1}", DIRECT_MESSAGE_PROVIDER_SCHEME, op);
    for (field, expected) in [
        ("schema", "elastos.provider.invocation/v1"),
        ("source", DIRECT_MESSAGE_PROVIDER_SCHEME),
        ("target", DIRECT_MESSAGE_PROVIDER_SCHEME),
        ("op", op),
        ("capability", capability.as_str()),
        ("transport", "carrier-provider-plane"),
        ("transfer", "json"),
    ] {
        if runtime.get(field).and_then(serde_json::Value::as_str) != Some(expected) {
            anyhow::bail!("direct message provider invocation is invalid");
        }
    }
    crate::collaboration_protocol::authenticated_carrier_source_endpoint(runtime.get("carrier"))
}

/// The time an answer arrives. One delivery pass takes one time at its start
/// and may then wait for several Homes, so an answer is judged by the clock
/// when it is here.
pub(crate) fn answer_clock(pass_started: u64) -> u64 {
    pass_started.max(now_ts())
}

/// Signs the acceptance receipt for a verified collaboration message. Shared so
/// the profile update path settles deliveries with the same receipt contract.
pub(crate) fn acceptance_receipt_for(
    signing_key: &impl DomainSigner,
    message: &VerifiedCollaborationMessage,
    now: u64,
) -> anyhow::Result<Vec<u8>> {
    receipt_for(signing_key, message, now)
}

fn receipt_for(
    signing_key: &impl DomainSigner,
    message: &VerifiedCollaborationMessage,
    now: u64,
) -> anyhow::Result<Vec<u8>> {
    use elastos_common::collaboration_protocol::{
        canonical_collaboration_acceptance_receipt_bytes,
        canonical_signed_collaboration_acceptance_receipt_bytes, CollaborationAcceptanceReceipt,
        SignedCollaborationAcceptanceReceipt, COLLABORATION_ACCEPTANCE_RECEIPT_SCHEMA_V1,
        COLLABORATION_ACCEPTANCE_RECEIPT_SIGNATURE_DOMAIN_V1,
    };
    let payload = CollaborationAcceptanceReceipt {
        schema: COLLABORATION_ACCEPTANCE_RECEIPT_SCHEMA_V1.to_string(),
        network_id: message.envelope().payload.network_id.clone(),
        message_envelope_sha256: message.envelope_sha256().to_string(),
        conversation_id: message.envelope().payload.conversation_id.clone(),
        sender_profile_did: message.envelope().payload.sender_profile_did.clone(),
        message_id: message.envelope().payload.message_id.clone(),
        message_nonce: message.envelope().payload.nonce.clone(),
        recipient_endpoint_did: signing_key.signer_did(),
        accepted_at: now,
    };
    let (signature, signer_did) = sign_in_domain(
        signing_key,
        COLLABORATION_ACCEPTANCE_RECEIPT_SIGNATURE_DOMAIN_V1,
        &canonical_collaboration_acceptance_receipt_bytes(&payload)?,
    )?;
    canonical_signed_collaboration_acceptance_receipt_bytes(&SignedCollaborationAcceptanceReceipt {
        payload,
        signature,
        signer_did,
    })
    .map_err(Into::into)
}

pub(crate) struct DirectMessageIntent<'a> {
    pub(crate) request_id: &'a str,
    pub(crate) conversation_id: &'a str,
    pub(crate) recipient_profile_did: &'a str,
    pub(crate) text: &'a str,
}

#[cfg(all(test, unix))]
pub(crate) fn prepare_direct_message(
    signing_key: &impl DomainSigner,
    network: &VerifiedCollaborationNetworkProfile,
    sender_profile: &VerifiedCollaborationProfileDocument,
    intent: DirectMessageIntent<'_>,
    now: u64,
) -> anyhow::Result<Vec<u8>> {
    let content = DirectMessageContent {
        request_id: intent.request_id.to_string(),
        text: intent.text.to_string(),
        ..DirectMessageContent::default()
    };
    prepare_direct_content(
        signing_key,
        network,
        sender_profile,
        (intent.conversation_id, intent.recipient_profile_did),
        &content,
        now,
    )
}

/// Signs one envelope for `content`, to the Profile at the other end of the
/// conversation.
fn prepare_direct_content(
    signing_key: &impl DomainSigner,
    network: &VerifiedCollaborationNetworkProfile,
    sender_profile: &VerifiedCollaborationProfileDocument,
    (conversation_id, recipient_profile_did): (&str, &str),
    content: &DirectMessageContent,
    now: u64,
) -> anyhow::Result<Vec<u8>> {
    validate_id(conversation_id, "direct conversation_id")?;
    crate::crypto::decode_did_key(recipient_profile_did)
        .context("invalid direct message recipient Profile DID")?;
    let signer_did = signing_key.signer_did();
    if !sender_profile.authorizes_signer(&signer_did, "chat", DIRECT_MESSAGE_PAYLOAD_TYPE) {
        anyhow::bail!("direct message signer is not authorized by the sender Profile");
    }
    content.check()?;
    let payload = serde_json::to_value(content)?;
    validate_payload_type(DIRECT_MESSAGE_PAYLOAD_TYPE)?;
    if serde_json::to_vec(&payload)?.len() > MAX_COLLABORATION_PAYLOAD_BYTES {
        anyhow::bail!("direct message payload is too large");
    }
    let expires_at = now
        .checked_add(DIRECT_MESSAGE_TTL_SECS)
        .context("direct message expiry overflows")?;
    let message = CollaborationMessage {
        schema: COLLABORATION_MESSAGE_SCHEMA_V1.to_string(),
        network_id: network.profile().network_id.clone(),
        conversation_id: conversation_id.to_string(),
        message_id: random_hex()?,
        nonce: random_hex()?,
        created_at: now,
        expires_at,
        sender_profile_did: sender_profile.document().profile_did.clone(),
        sender_service: "chat".to_string(),
        recipient: CollaborationRecipient {
            kind: CollaborationRecipientKind::Profile,
            id: recipient_profile_did.to_string(),
        },
        payload_type: DIRECT_MESSAGE_PAYLOAD_TYPE.to_string(),
        payload,
    };
    let payload_bytes = canonical_collaboration_message_bytes(&message)?;
    let (signature, signer_did) = sign_in_domain(
        &signing_key.on_behalf_of(&message.sender_profile_did),
        COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
        &payload_bytes,
    )?;
    let envelope = canonical_signed_collaboration_message_bytes(&SignedCollaborationMessage {
        payload: message,
        signature,
        signer_did,
    })?;
    verify_collaboration_message(&envelope, network, "chat", now)?;
    Ok(envelope)
}

pub(crate) fn verify_direct_message(
    bytes: &[u8],
    network: &VerifiedCollaborationNetworkProfile,
    conversation_id: &str,
    sender_profile: &VerifiedCollaborationProfileDocument,
    recipient_profile: &VerifiedCollaborationProfileDocument,
    now: u64,
) -> anyhow::Result<VerifiedCollaborationMessage> {
    let message = verify_collaboration_message(bytes, network, "chat", now)?;
    validate_direct_message_authority(
        message,
        conversation_id,
        sender_profile,
        &recipient_profile.document().profile_did,
    )
}

fn validate_direct_message_authority(
    message: VerifiedCollaborationMessage,
    conversation_id: &str,
    sender_profile: &VerifiedCollaborationProfileDocument,
    recipient_profile_did: &str,
) -> anyhow::Result<VerifiedCollaborationMessage> {
    let payload = &message.envelope().payload;
    if payload.conversation_id != conversation_id
        || payload.sender_profile_did != sender_profile.document().profile_did
        || payload.recipient.kind != CollaborationRecipientKind::Profile
        || payload.recipient.id != recipient_profile_did
        || payload.payload_type != DIRECT_MESSAGE_PAYLOAD_TYPE
    {
        anyhow::bail!("direct message authority does not match the accepted contact");
    }
    if !sender_profile.authorizes_signer(
        &message.envelope().signer_did,
        "chat",
        DIRECT_MESSAGE_PAYLOAD_TYPE,
    ) {
        anyhow::bail!("direct message signer is not authorized by the sender Profile");
    }
    DirectMessageContent::of(payload)?;
    Ok(message)
}

/// What one conversation holds in the store, and the terminal record it gives
/// up first: a settled one before an abandoned one, then the oldest.
#[derive(Default)]
struct ConversationUse {
    messages: usize,
    bytes: usize,
    oldest: Option<(bool, u64, String, usize)>,
}

fn stored_message(entry: &StoredMessage) -> anyhow::Result<(String, CollaborationMessage)> {
    let bytes = decode(&entry.envelope, "direct message")?;
    let envelope: SignedCollaborationMessage =
        serde_json::from_slice(&bytes).context("invalid stored direct message")?;
    Ok((
        collaboration_message_envelope_sha256(&bytes),
        envelope.payload,
    ))
}

/// The envelope's lifetime plus skew has passed: no Home sends or takes it any
/// more, so its record may be deleted.
fn terminal(message: &CollaborationMessage, now: u64) -> bool {
    message
        .expires_at
        .saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
        <= now
}

fn random_hex() -> anyhow::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).context("OS randomness unavailable for direct message ID")?;
    Ok(hex::encode(bytes))
}
fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
fn decode(value: &str, label: &str) -> anyhow::Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .with_context(|| format!("invalid {label} encoding"))
}

#[cfg(test)]
mod friend_tests;
#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
#[tokio::test]
async fn did_route_resolver_deliver_refuses_removed_recipient() {
    let (_root, a, b) = crate::did_route_resolver::tests::contacts::crossed_pair().await;
    let direct = b.service.direct_message_service();
    let profile = &b.identity.profile;
    let recipient = a.store.local_profile_did();
    let now = now_ts();
    direct
        .register_verified_context_for_test(b.store.clone(), profile.clone())
        .unwrap();
    let context = direct.context(b.store.local_profile_did(), now).unwrap();
    let contacts = b.store.snapshot().unwrap();
    let prepare = |conversation_id| {
        prepare_direct_message(
            &b.identity.device_key,
            &b.service.network_profile(),
            profile,
            DirectMessageIntent {
                request_id: "route-test",
                conversation_id,
                recipient_profile_did: recipient,
                text: "Hello: Alice 👋",
            },
            now,
        )
        .unwrap()
    };
    let endpoint = a.store.local_device_did();
    let message = prepare(contacts.contacts()[0].conversation_id());
    // A verified message waits for delivery on this Home without a transport.
    assert_eq!(
        direct
            .deliver(&context, &message, endpoint, now)
            .await
            .unwrap(),
        DirectDeliveryStatus::Pending
    );
    let wrong = prepare("other-conversation");
    let error = direct
        .deliver(&context, &wrong, endpoint, now)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "direct message authority does not match the accepted contact"
    );
    let error = direct
        .deliver(&context, &message, b.store.local_device_did(), now)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "direct message route does not match the recipient Profile"
    );
    b.service
        .remove_contact(&b.store, profile, recipient, now)
        .await
        .unwrap();
    let error = direct
        .deliver(&context, &message, a.store.local_device_did(), now)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        crate::did_route_resolver::REMOVED_PROFILE_CONTACT
    );
    assert!(context.message_store.records().unwrap().is_empty());
}
