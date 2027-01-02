//! Runtime-owned discovery relay path for signed advertisements and contact requests.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use base64::Engine as _;
use elastos_common::collaboration_protocol::{
    canonical_collaboration_message_bytes, canonical_signed_collaboration_message_bytes,
    collaboration_message_envelope_sha256, CollaborationMessage, CollaborationRecipient,
    CollaborationRecipientKind, SignedCollaborationMessage, COLLABORATION_MESSAGE_SCHEMA_V1,
    COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1, MAX_COLLABORATION_CLOCK_SKEW_SECS,
};
use elastos_identity::DidSigner;
use elastos_runtime::provider::{
    Provider, ProviderCarrierRoute, ProviderError, ProviderInvocation, ProviderInvocationTransport,
    ProviderRegistry, ProviderTransfer,
};
#[cfg(test)]
use elastos_runtime::signature::SigningKey;
use serde::{Deserialize, Serialize};

use crate::collaboration_contact_store::{
    verify_contact_decision_profile, CollaborationContactStore, PendingIncomingContactRequest,
};
use crate::collaboration_core::random_hex_128;
use crate::collaboration_direct_messages::CollaborationDirectMessageService;
use crate::collaboration_discovery::{
    canonical_signed_collaboration_contact_decision_receipt_bytes,
    verify_collaboration_contact_decision_receipt, verify_collaboration_contact_request,
    verify_collaboration_discovery_advertisement, verify_collaboration_discovery_mailbox_poll,
    verify_collaboration_discovery_withdrawal,
    verify_collaboration_profile_contact_decision_receipt,
    verify_collaboration_profile_contact_request, verify_collaboration_profile_mailbox_poll,
    CollaborationContactDecision, CollaborationContactDecisionReceipt,
    CollaborationContactRequestPayload, CollaborationDiscoveryAdvertisementPayload,
    CollaborationDiscoveryMailboxKind, CollaborationDiscoveryMailboxPollPayload,
    CollaborationDiscoveryWithdrawalPayload, CollaborationProfileContactRequestPayload,
    CollaborationProfileMailboxPollPayload, SignedCollaborationContactDecisionReceipt,
    VerifiedCollaborationContactRequest, VerifiedCollaborationDiscoveryAdvertisement,
    VerifiedCollaborationProfileContactRequest, COLLABORATION_CONTACT_DECISION_RECEIPT_SCHEMA_V1,
    COLLABORATION_CONTACT_DECISION_RECEIPT_SIGNATURE_DOMAIN_V1,
    COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
    COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS, COLLABORATION_DISCOVERY_CONTACT_ID,
    COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
    COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS, COLLABORATION_DISCOVERY_CONTROL_TTL_SECS,
    COLLABORATION_DISCOVERY_DIRECTORY_ID, COLLABORATION_DISCOVERY_MAILBOX_POLL_PAYLOAD_TYPE,
    COLLABORATION_DISCOVERY_SERVICE, COLLABORATION_DISCOVERY_WITHDRAWAL_PAYLOAD_TYPE,
    COLLABORATION_PROFILE_CONTACT_ID, COLLABORATION_PROFILE_CONTACT_REQUEST_TTL_SECS,
    MAX_COLLABORATION_CONTACT_DECISION_RECEIPT_BYTES,
};
use crate::collaboration_network::{
    CollaborationBootstrapPeer, VerifiedCollaborationNetworkProfile,
};
use crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument;
use crate::collaboration_protocol::validate_id;
use crate::crypto::sign_in_domain;
use crate::sealed::letterbox;

mod contact_request_outcome;
pub(crate) use contact_request_outcome::ProfileContactRequestOutcome;

const COLLABORATION_DISCOVERY_PROVIDER_SCHEME: &str = "collaboration";
const MAX_DISCOVERY_CLIENT_STATES: usize = 32;
const MAX_DISCOVERY_QUERY_RESULTS: usize = 32;
const MAX_DISCOVERY_REQUESTS_PER_RECIPIENT: usize = 32;
const MAX_DISCOVERY_RECEIPTS_PER_RECIPIENT: usize = 32;
const MAX_DISCOVERY_TOTAL_ADVERTISEMENTS: usize = 64;
const MAX_DISCOVERY_TOTAL_REQUESTS: usize = 64;
const MAX_DISCOVERY_TOTAL_REQUEST_MAILBOX_ENTRIES: usize = 64;
const MAX_DISCOVERY_TOTAL_DECISION_MAILBOX_ENTRIES: usize = 64;
// Per-Home relay limits, so one Home cannot fill the shared Discovery list or
// the request store. A Home's Carrier endpoint is its signing device, and the
// relay admits a listing or request only from the device that signed it.
// Profiles are free to mint, so the device bounds one Home.
const MAX_DISCOVERY_ADVERTISEMENTS_PER_DEVICE: usize = 4;
const MAX_DISCOVERY_REQUESTS_PER_SENDER: usize = 8;
const MAX_DISCOVERY_REQUESTS_PER_DEVICE: usize = 16;
const DISCOVERY_PROVIDER_TIMEOUT_MS: u64 = 5_000;
const DISCOVERY_ADVERTISEMENT_RENEWAL_WINDOW_SECS: u64 = 60;
const MAX_DISCOVERY_SYNC_CONTEXTS: usize = 32;
// A worker pass may make several bounded provider calls per Profile context.
// Keep the batch deliberately small so one unavailable relay cannot occupy the
// dedicated Runtime sync task for an unbounded run of contexts.
const MAX_DISCOVERY_SYNC_WORK_PER_WAKE: usize = 1;
const DISCOVERY_SYNC_ENABLED_CADENCE_SECS: u64 = 15;
const DISCOVERY_SYNC_IDLE_CADENCE_SECS: u64 = 30;
const DIRECT_SYNC_CADENCE_SECS: u64 = 15;
const PROFILE_SYNC_CADENCE_SECS: u64 = 15;
/// Declared end-of-life for signed contact revocations: the exact removal
/// fact is re-minted into a fresh envelope and delivery continues until the
/// removed peer's device acknowledges it.
const DECLARED_CONTACT_REVOCATION_END_OF_LIFE: crate::collaboration_delivery::DeliveryEndOfLife =
    crate::collaboration_delivery::DeliveryEndOfLife::RemintExact;
const DISCOVERY_SYNC_BASE_BACKOFF_SECS: u64 = 5;
const DISCOVERY_SYNC_MAX_BACKOFF_SECS: u64 = 60;
/// While a person has Discovery on and is waiting to see people, a failed
/// relay pass retries within this bound instead of the idle backoff ceiling.
const DISCOVERY_SYNC_ENABLED_MAX_BACKOFF_SECS: u64 = 15;
const MAX_DISCOVERY_OUTBOX_SENDS_PER_SYNC: usize = 4;
// Relay limits for requests addressed by Profile DID. They live 24 h, so the
// totals are larger than v1's. Each identity and each device has a limit for
// what it sends, and each person one for what waits for them.
const MAX_PROFILE_REQUESTS_PER_SENDER: usize = 8;
const MAX_PROFILE_REQUESTS_PER_DEVICE: usize = 16;
const MAX_PROFILE_REQUESTS_PER_RECIPIENT: usize = 16;
const MAX_PROFILE_TOTAL_REQUESTS: usize = 512;
const MAX_PROFILE_DECISIONS_PER_REQUESTER: usize = 32;
const MAX_PROFILE_TOTAL_DECISIONS: usize = 512;
/// One new request by DID per device per this many seconds.
const PROFILE_REQUEST_DEVICE_INTERVAL_SECS: u64 = 5;
/// What the Community node is known to do with Profile-contact operations.
const PROFILE_RELAY_SUPPORT_UNKNOWN: u8 = 0;
const PROFILE_RELAY_SUPPORTED: u8 = 1;
/// It answered the v1 Discovery poll but not this Profile's own mailbox poll
/// twice in a row: it runs a release older than 0.8.0, so a request by DID
/// would never be delivered.
const PROFILE_RELAY_UNSUPPORTED: u8 = 2;
/// The same, once so far: maybe a passing failure, so still as unknown.
const PROFILE_RELAY_SUSPECT: u8 = 3;
/// Before the first request by DID, the gap between the two mailbox reads
/// that tell an older node from a passing failure.
const PROFILE_RELAY_RECHECK_MILLIS: u64 = 500;
pub(crate) const UNSUPPORTED_RELAY_OPERATION: &str =
    "unsupported collaboration discovery operation";
/// A signed Profile beside a decision larger than this is refused unparsed.
const MAX_RELAY_SIGNED_PROFILE_BYTES: usize = 64 * 1024;
/// Requests by DID sent per pass: the relay admits one new request per device
/// per `PROFILE_REQUEST_DEVICE_INTERVAL_SECS`, so a second would be refused.
const MAX_PROFILE_REQUEST_SENDS_PER_SYNC: usize = 1;
/// Acceptances handed straight to the asker's Home per pass. They rotate, so
/// a Home that is off does not hold up the others or this pass's messages.
const MAX_ACCEPTANCE_DELIVERIES_PER_SYNC: usize = 1;

type ClientStates = BTreeMap<String, DiscoveryClientState>;
type SyncContexts = BTreeMap<DiscoverySyncContextKey, DiscoverySyncContext>;

#[cfg(all(test, unix))]
#[derive(Default)]
struct WithdrawalPause {
    reached: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[cfg(all(test, unix))]
tokio::task_local! {
    static WITHDRAWAL_PAUSE: Arc<WithdrawalPause>;
}

#[derive(Clone)]
pub struct CollaborationDiscoveryService {
    community_membership: Option<Arc<crate::collaboration_release_network::CommunityMembership>>,
    authority: Arc<CollaborationDiscoveryAuthority>,
    registry: Arc<ProviderRegistry>,
    bootstrap_peers: Arc<Vec<CollaborationBootstrapPeer>>,
    state: Arc<Mutex<ClientStates>>,
    sync_contexts: Arc<Mutex<SyncContexts>>,
    /// Roots whose Profile head was replaced by this process's owner import.
    /// Registration for these roots must follow the Profile on disk.
    recovered_profile_roots: Arc<Mutex<BTreeSet<RecoveredProfileRoot>>>,
    sync_pass_lock: Arc<tokio::sync::Mutex<()>>,
    intent_mutex: Arc<Mutex<()>>,
    direct_messages: CollaborationDirectMessageService,
    profile_updates: crate::collaboration_profile_updates::CollaborationProfileUpdateService,
    /// What the Community node is known to do with Profile-contact
    /// operations: unknown until it answers, then supported, or unsupported
    /// when it answers v1 Discovery but not them. Any success sets supported.
    profile_relay_support: Arc<std::sync::atomic::AtomicU8>,
    /// What the Community relay has accepted from this Home's Profile-contact
    /// outbox, so delivered items leave it and the rest rotate.
    profile_outbox: Arc<Mutex<ProfileContactOutbox>>,
    /// Which acceptances the asker's own Home has confirmed. After a restart
    /// each is handed over once more, and that Home confirms it again.
    acceptance_outbox: Arc<Mutex<ProfileContactOutbox>>,
    /// The signed names of people asked from `Public now`, by Profile DID, so
    /// People can name a waiting request after the listing is gone.
    asked_from_public: Arc<Mutex<BTreeMap<String, String>>>,
    custody_messages: crate::collaboration_custody_messages::CollaborationCustodyMessageService,
    /// Whether this Home joined the line that contacts share for Services.
    services_line: Arc<std::sync::atomic::AtomicBool>,
}

/// In-memory delivery record of the Profile-contact outbox. The store keeps
/// every request and decision to send until it expires; this records which
/// ones the relay has accepted, under the relay epoch that accepted them. A
/// new epoch means the relay restarted and lost them, so they are due again;
/// a Home restart forgets the record and sends everything once more, which
/// the relay accepts as replays.
#[derive(Default)]
struct ProfileContactOutbox {
    relay_epoch: Option<String>,
    /// Outbox item key to its delivery mark, per local Profile DID.
    marks: HashMap<String, HashMap<String, ProfileOutboxMark>>,
    /// Monotonic attempt counter: the least recently attempted goes first.
    attempts: u64,
    /// Letters at the Community node that this Home has dealt with, per local
    /// Profile DID. The next question says so, and the node forgets them.
    letters_done: HashMap<String, Vec<String>>,
}

#[derive(Clone, Copy, Default)]
struct ProfileOutboxMark {
    delivered: bool,
    attempted: u64,
}

impl ProfileContactOutbox {
    /// Every relay answer names its epoch; a different one voids every
    /// delivered mark.
    fn observe_relay_epoch(&mut self, relay_epoch: &str) {
        if self.relay_epoch.as_deref() == Some(relay_epoch) {
            return;
        }
        for marks in self.marks.values_mut() {
            for mark in marks.values_mut() {
                mark.delivered = false;
            }
        }
        self.relay_epoch = Some(relay_epoch.to_string());
    }

    /// Up to `limit` of `items` the relay does not hold, least recently
    /// attempted first, so each is tried within `ceil(due / limit)` passes.
    /// Marks for items no longer in the store's outbox are dropped.
    fn due<T>(
        &mut self,
        profile_did: &str,
        items: Vec<(String, T)>,
        live: &HashSet<String>,
        limit: usize,
    ) -> Vec<(String, T)> {
        let marks = self.marks.entry(profile_did.to_string()).or_default();
        marks.retain(|key, _| live.contains(key));
        let mut due = items
            .into_iter()
            .enumerate()
            .filter(|(_, (key, _))| !marks.get(key).is_some_and(|mark| mark.delivered))
            .map(|(order, item)| {
                let attempted = marks.get(&item.0).map_or(0, |mark| mark.attempted);
                (attempted, order, item)
            })
            .collect::<Vec<_>>();
        due.sort_by_key(|(attempted, order, _)| (*attempted, *order));
        due.into_iter()
            .take(limit)
            .map(|(_, _, item)| item)
            .collect()
    }

    fn record_attempt(&mut self, profile_did: &str, key: &str, delivered: bool) {
        self.attempts += 1;
        let attempted = self.attempts;
        self.marks
            .entry(profile_did.to_string())
            .or_default()
            .insert(
                key.to_string(),
                ProfileOutboxMark {
                    delivered,
                    attempted,
                },
            );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CollaborationDiscoveryStatus {
    community_paused: bool,
    available: bool,
    connecting: bool,
    enabled: bool,
    expires_at: Option<u64>,
    remote_visibility_may_remain_until: Option<u64>,
    visible_people: Vec<DiscoveryVisiblePerson>,
    incoming_requests: Vec<PendingIncomingContactRequest>,
}

/// Why a request by Profile DID was refused. `Display` is the exact text a
/// person sees; none of them echoes the DID back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileContactRequestRefusal {
    /// Not a canonical `did:key`.
    InvalidProfileId,
    /// This Home's own device DID (System shows it), not a Profile DID.
    OwnDeviceId,
    /// Another Home's device DID this Home knows — a contact's or a
    /// Community member's in presence — not a Profile DID.
    OtherHomeDeviceId,
    /// The local Profile already has the maximum of undecided outgoing
    /// requests by DID.
    TooManyWaiting,
    /// This Profile blocked them.
    Blocked,
    /// This Home left Community.
    CommunityLeft,
    /// The Community node refused the last profile-contact operations, so a
    /// queued request would not be delivered.
    Undeliverable,
    ClockWentBack,
}

impl std::fmt::Display for ProfileContactRequestRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidProfileId => {
                formatter.write_str(say!("server.that_isnt_a_persons_id_ask_them_to_copy_it_in"))
            }
            Self::OwnDeviceId => {
                formatter.write_str(say!("server.thats_the_id_of_this_device_use_the_id_shown"))
            }
            Self::OtherHomeDeviceId => {
                formatter.write_str(say!("server.thats_the_id_of_their_device_use_the_id_shown"))
            }
            Self::TooManyWaiting => write!(
                formatter,
                say!("server.you_have_max_waiting_outgoing_profile"),
                max_waiting_outgoing_profile_requests =
                    crate::collaboration_contact_store::MAX_WAITING_OUTGOING_PROFILE_REQUESTS
            ),
            Self::Blocked => {
                formatter.write_str(say!("server.you_blocked_this_person_unblock_them_in"))
            }
            Self::CommunityLeft => {
                formatter.write_str(crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL)
            }
            Self::Undeliverable => formatter.write_str(PROFILE_CONTACT_UNDELIVERABLE_DETAIL),
            Self::ClockWentBack => {
                formatter.write_str(say!("server.the_clock_of_the_computer_that_runs_home"))
            }
        }
    }
}

impl std::error::Error for ProfileContactRequestRefusal {}

/// Why a request by DID would not arrive while the Community node refuses the
/// Profile-contact operations: the refusal's text, and what People shows on a
/// waiting request then. Discovery-bound requests still reach older Homes.
pub(crate) const PROFILE_CONTACT_UNDELIVERABLE_DETAIL: &str =
    say!("server.they_may_be_on_an_older_version_ask_them_to");

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveryVisiblePerson {
    advertisement_id: String,
    /// Kept inside Runtime to match a visible person to a Chat participant.
    profile_did: String,
    display_name: String,
    handle: Option<String>,
    last_seen_at: u64,
    expires_at: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderAdvertisementRequest {
    op: String,
    advertisement: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderQueryRequest {
    op: String,
    advertisement: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderWithdrawalRequest {
    op: String,
    withdrawal: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderContactRequest {
    op: String,
    request: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderMailboxPollRequest {
    op: String,
    poll: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderDecisionReceiptRequest {
    op: String,
    receipt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderAdvertisementResponse {
    status: String,
    data: DiscoveryProviderAdvertisementData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderAdvertisementData {
    advertisements: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderStatusResponse {
    status: String,
    #[serde(rename = "data")]
    _data: DiscoveryProviderEmptyData,
}

// Profile-contact relay ops. Additive: the v1 ops and their response shapes
// stay byte-for-byte unchanged, because alpha.25 clients deny unknown fields.
//
// `{"op":"send_profile_contact_request","request":<b64 signed request>}`
//   → `{"status":"ok","data":{"relay_epoch":<hex>}}`
// `{"op":"poll_profile_mailbox","poll":<b64 signed poll>}`
//   → `{"status":"ok","data":{"requests":[<b64>],"decisions":[{"receipt":<b64>,"recipient_profile":<b64>}],"relay_epoch":<hex>}}`
//   (only the list named by the poll's `mailbox_kind` is non-empty)
// `{"op":"submit_profile_contact_decision","request":<b64>,"receipt":<b64>,"recipient_profile":<b64>}`
//   → `{"status":"ok","data":{"relay_epoch":<hex>}}`
// The decision op carries the request so the relay can verify it after a
// restart has lost the request; the stored decision entry is self-contained.
// `relay_epoch` is random per relay start: a Home that sees it change sends
// again what the restarted relay no longer holds.
const PROFILE_CONTACT_SEND_OP: &str = "send_profile_contact_request";
const PROFILE_CONTACT_POLL_OP: &str = "poll_profile_mailbox";
const PROFILE_CONTACT_DECISION_OP: &str = "submit_profile_contact_decision";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderProfileDecisionRequest {
    op: String,
    request: String,
    receipt: String,
    recipient_profile: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderProfileAcceptedResponse {
    status: String,
    data: DiscoveryProviderProfileAcceptedData,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderProfileAcceptedData {
    relay_epoch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderProfileMailboxResponse {
    status: String,
    data: DiscoveryProviderProfileMailboxData,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderProfileMailboxData {
    requests: Vec<String>,
    decisions: Vec<DiscoveryProviderProfileDecisionEntry>,
    relay_epoch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderProfileDecisionEntry {
    receipt: String,
    /// The deciding Profile's canonical signed document (base64): its DID is
    /// the requested DID and it authorizes the receipt signer.
    recipient_profile: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderEmptyData {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderMailboxResponse {
    status: String,
    data: DiscoveryProviderMailboxData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryProviderMailboxData {
    requests: Vec<String>,
    decisions: Vec<String>,
}

#[derive(Clone)]
struct DiscoveryClientState {
    current_advertisement: Option<CachedAdvertisement>,
    visible_advertisements: BTreeMap<String, CachedAdvertisement>,
    observed_profile_heads: BTreeMap<String, ObservedProfileHead>,
    remote_visibility_may_remain_until: Option<u64>,
    transport_available: bool,
    /// Discovery was just turned on and no relay pass has finished since.
    connecting: bool,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DiscoverySyncContextKey {
    principal_id: String,
    localhost_root: String,
    profile_did: String,
}

#[derive(Clone)]
struct DiscoverySyncContext {
    store: Arc<CollaborationContactStore>,
    profile: VerifiedCollaborationProfileDocument,
    session_id: String,
    proof_binding_id: Option<String>,
    grant_id: String,
    discovery_next_wake_at: u64,
    discovery_failures: u8,
    direct_next_wake_at: u64,
    direct_failures: u8,
    profile_next_wake_at: u64,
    profile_failures: u8,
    #[cfg(test)]
    verified_for_test: bool,
}

impl Default for DiscoveryClientState {
    fn default() -> Self {
        Self {
            current_advertisement: None,
            visible_advertisements: BTreeMap::new(),
            observed_profile_heads: BTreeMap::new(),
            remote_visibility_may_remain_until: None,
            transport_available: true,
            connecting: false,
        }
    }
}

#[derive(Clone)]
struct CachedAdvertisement {
    envelope_bytes: Vec<u8>,
    verified: VerifiedCollaborationDiscoveryAdvertisement,
}

#[derive(Clone)]
struct ObservedProfileHead {
    revision: u64,
    profile_envelope_sha256: String,
    observed_at: u64,
}

struct CollaborationDiscoveryAuthority {
    signing_key: DidSigner,
    profile: VerifiedCollaborationNetworkProfile,
}

#[derive(Clone, Copy)]
struct CollaborationMessageTiming {
    created_at: u64,
    ttl_secs: u64,
}

struct CollaborationDiscoveryRelayProvider {
    profile: VerifiedCollaborationNetworkProfile,
    state: Mutex<DiscoveryRelayState>,
    letters: letterbox::Letterbox,
    /// Random per start; Profile-contact answers carry it.
    epoch: String,
}

struct DiscoveryRelayState {
    advertisements: HashMap<String, CachedAdvertisement>,
    requests: HashMap<String, RelayContactRequest>,
    request_mailboxes: HashMap<String, Vec<String>>,
    /// Requests addressed by Profile DID, in their own mailboxes so an
    /// alpha.25 poll of the v1 mailboxes never meets one.
    profile_requests: HashMap<String, RelayProfileContactRequest>,
    profile_request_mailboxes: HashMap<String, Vec<String>>,
    /// Self-contained decision entries per requester Profile DID; they stay
    /// until their own expiry even after the request is gone.
    profile_decision_mailboxes: HashMap<String, Vec<RelayProfileDecision>>,
    /// When each device last sent a new request by DID.
    profile_request_sent_at: HashMap<String, u64>,
    decision_mailboxes: HashMap<String, Vec<RelayDecision>>,
}

#[derive(Clone)]
struct RelayContactRequest {
    envelope_bytes: Vec<u8>,
    verified: VerifiedCollaborationContactRequest,
    advertisement: CachedAdvertisement,
}

#[derive(Clone)]
struct RelayDecision {
    envelope_bytes: Vec<u8>,
    request_hash: String,
}

#[derive(Clone)]
struct RelayProfileContactRequest {
    envelope_bytes: Vec<u8>,
    verified: VerifiedCollaborationProfileContactRequest,
}

/// Everything the requester needs, without the relay holding the request.
#[derive(Clone)]
struct RelayProfileDecision {
    request_hash: String,
    receipt_bytes: Vec<u8>,
    recipient_profile_bytes: Vec<u8>,
    expires_at: u64,
}

impl CollaborationDiscoveryService {
    pub(crate) async fn new(
        signing_key: impl Into<DidSigner>,
        profile: VerifiedCollaborationNetworkProfile,
        registry: Arc<ProviderRegistry>,
    ) -> anyhow::Result<Self> {
        let signing_key: DidSigner = signing_key.into();
        let provider: Arc<dyn Provider> =
            Arc::new(CollaborationDiscoveryRelayProvider::new(profile.clone()));
        crate::provider_claims::register_builtin(&registry, "collaboration", provider).await?;
        let direct_messages = CollaborationDirectMessageService::new(
            signing_key.clone(),
            profile.clone(),
            registry.clone(),
        )
        .await?;
        let profile_updates =
            crate::collaboration_profile_updates::CollaborationProfileUpdateService::new(
                signing_key.clone(),
                profile.clone(),
                registry.clone(),
            )
            .await?;
        let custody_messages =
            crate::collaboration_custody_messages::CollaborationCustodyMessageService::new(
                signing_key.clone(),
                profile.clone(),
                registry.clone(),
            )
            .await?;
        Ok(Self {
            community_membership: None,
            authority: Arc::new(CollaborationDiscoveryAuthority::new(
                signing_key,
                profile.clone(),
            )),
            registry,
            bootstrap_peers: Arc::new(profile.profile().bootstrap_peers.clone()),
            state: Arc::new(Mutex::new(BTreeMap::new())),
            sync_contexts: Arc::new(Mutex::new(BTreeMap::new())),
            recovered_profile_roots: Arc::new(Mutex::new(BTreeSet::new())),
            sync_pass_lock: Arc::new(tokio::sync::Mutex::new(())),
            intent_mutex: Arc::new(Mutex::new(())),
            direct_messages,
            profile_updates,
            profile_relay_support: Arc::new(std::sync::atomic::AtomicU8::new(
                PROFILE_RELAY_SUPPORT_UNKNOWN,
            )),
            profile_outbox: Arc::new(Mutex::new(ProfileContactOutbox::default())),
            acceptance_outbox: Arc::new(Mutex::new(ProfileContactOutbox::default())),
            asked_from_public: Arc::new(Mutex::new(BTreeMap::new())),
            custody_messages,
            services_line: Arc::default(),
        })
    }

    pub(crate) fn network_profile(&self) -> VerifiedCollaborationNetworkProfile {
        self.authority.profile.clone()
    }

    pub(crate) fn with_community_membership(
        mut self,
        membership: Arc<crate::collaboration_release_network::CommunityMembership>,
    ) -> Self {
        self.community_membership = Some(membership);
        self
    }

    pub(crate) fn community_joined(&self) -> bool {
        self.community_membership
            .as_ref()
            .is_none_or(|membership| membership.joined())
    }

    /// Services runs in a blocking Home projection after owner/contact checks.
    /// Use this Runtime's existing Carrier instead of attaching a second shell.
    pub(crate) fn request_services_peer_blocking(
        &self,
        op: &str,
        mut request: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::ensure!(
            matches!(
                op,
                "get_ticket"
                    | "gossip_join"
                    | "gossip_join_peers"
                    | "gossip_send"
                    | "gossip_recv"
                    | "gossip_leave"
            ),
            "unsupported Services peer operation"
        );
        if op == "gossip_join" {
            self.services_line
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // Joining can wait for the first peer. The deadline is for the rest.
        let wait = std::time::Duration::from_millis(request["wait_ms"].as_u64().unwrap_or(0));
        let object = request
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("Services peer request must be an object"))?;
        object.insert("op".to_string(), serde_json::Value::String(op.to_string()));
        let executor = tokio::runtime::Handle::try_current()?;
        executor.block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(3) + wait,
                self.registry.send_raw("peer", &request),
            )
            .await
            .map_err(|_| anyhow::anyhow!("Services peer operation deadline"))?
            .map_err(anyhow::Error::from)
        })
    }

    pub(crate) fn is_on_services_line(&self) -> bool {
        self.services_line.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Leaves the Services line. The next pass repeats a leave that failed.
    pub(crate) fn leave_services_line_blocking(&self, topic: &str) -> anyhow::Result<()> {
        let answer = self
            .request_services_peer_blocking("gossip_leave", serde_json::json!({"topic": topic}))?;
        anyhow::ensure!(
            answer["status"] == "ok" || answer["code"] == "not_joined",
            "Carrier did not leave the Services line"
        );
        self.services_line
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// The ticket for Services on this Runtime. The handler is in-process.
    pub(crate) fn private_local_ticket_blocking(
        &self,
    ) -> anyhow::Result<crate::carrier::PrivateCarrierTicket> {
        let body =
            self.request_services_peer_blocking("get_ticket", serde_json::json!({"kept": true}))?;
        crate::carrier::require_services_private_ticket(&body)
    }

    /// The configured Runtime owns Services receive progress, independently of
    /// whether any Home or Inbox document is open. One principal per pass keeps
    /// work bounded; each pass reloads current protected authority and selection.
    pub(crate) async fn sync_services_mailboxes_once(&self, data_dir: &Path, round: usize) {
        let service = self.clone();
        let data_dir = data_dir.to_path_buf();
        let result = tokio::task::spawn_blocking(move || {
            crate::api::gateway::sync_runtime_services_mailboxes(
                &data_dir,
                &service,
                service.registry.as_ref(),
                round,
            )
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::debug!("Runtime Services mailbox pass unavailable");
        }
    }

    pub(crate) fn direct_message_service(&self) -> CollaborationDirectMessageService {
        self.direct_messages.clone()
    }

    /// Custody consent sends and receives through this service.
    pub(crate) fn custody_message_service(
        &self,
    ) -> crate::collaboration_custody_messages::CollaborationCustodyMessageService {
        self.custody_messages.clone()
    }

    pub(crate) fn profile_update_service(
        &self,
    ) -> crate::collaboration_profile_updates::CollaborationProfileUpdateService {
        self.profile_updates.clone()
    }

    /// Registers runtime-owned receive contexts for every verified Profile on
    /// the running Home. This uses only existing durable authority and never
    /// creates contact, Profile, or device state.
    pub(crate) fn register_runtime_owned_contexts(&self, data_dir: &Path) -> anyhow::Result<usize> {
        let local_device_did =
            match crate::collaboration_profile_authority::load_existing_device_did(data_dir)? {
                Some(did) => did,
                None => return Ok(0),
            };
        let mut registered = 0usize;
        for principal in crate::auth::active_passkey_principals(data_dir)? {
            let found = crate::collaboration_profile_authority::load_profile_authority(
                data_dir,
                &principal.principal_id,
                &principal.localhost_root,
            );
            let Some(profile) =
                crate::principal_did::or_skip_person(&principal.principal_id, found)?
            else {
                continue;
            };
            crate::collaboration_profile_authority::tell_community_own_key(
                data_dir,
                &profile,
                crate::auth::is_admin(&principal),
            );
            let registered_for_principal =
                (|| -> anyhow::Result<Arc<CollaborationContactStore>> {
                    let store = Arc::new(CollaborationContactStore::new(
                        data_dir,
                        &principal.principal_id,
                        &principal.localhost_root,
                        self.network_profile(),
                        &profile,
                        &local_device_did,
                    )?);
                    self.direct_messages.register_runtime_owned_context(
                        store.clone(),
                        profile.clone(),
                        &principal.proof_binding_id,
                    )?;
                    self.profile_updates.register_runtime_owned_context(
                        store.clone(),
                        profile.clone(),
                        &principal.proof_binding_id,
                    )?;
                    Ok(store)
                })();
            match registered_for_principal {
                Ok(store) => {
                    registered = registered.saturating_add(1);
                    // Custody is optional for a Profile: a failure here must
                    // not take Chat and People down with it.
                    if let Err(err) = self.custody_messages.register_runtime_owned_context(
                        store,
                        profile,
                        &principal.proof_binding_id,
                    ) {
                        tracing::warn!(
                            principal_id = %principal.principal_id,
                            error = %err,
                            "custody message registration skipped for this Profile"
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        principal_id = %principal.principal_id,
                        error = %err,
                        "collaboration registration skipped for this Profile"
                    );
                }
            }
        }
        Ok(registered)
    }

    /// The owner import may replace a newer in-memory Profile with the head it
    /// just wrote. Worker passes stay out until that head is the one in memory.
    /// `restore` reports whether that write is the Profile the import claims.
    pub(crate) async fn with_owner_profile_recovery<T>(
        &self,
        data_dir: &Path,
        principal_id: &str,
        localhost_root: &str,
        proof_binding_id: &str,
        restore: impl FnOnce() -> (T, bool),
    ) -> anyhow::Result<T> {
        let _pass = self.sync_pass_lock.lock().await;
        let (value, reconcile) = restore();
        if reconcile {
            self.install_restored_profile_contexts(
                data_dir,
                principal_id,
                localhost_root,
                proof_binding_id,
            )?;
        }
        Ok(value)
    }

    /// Drop this root's cached Profiles and publish the Profile now on disk.
    /// Callers hold the sync pass lock so a worker cannot advertise the old head.
    fn install_restored_profile_contexts(
        &self,
        data_dir: &Path,
        principal_id: &str,
        localhost_root: &str,
        proof_binding_id: &str,
    ) -> anyhow::Result<()> {
        let profile = crate::collaboration_profile_authority::load_profile_authority(
            data_dir,
            principal_id,
            localhost_root,
        )?
        .ok_or_else(|| anyhow::anyhow!("restored Profile authority not found"))?;
        let device_did =
            crate::collaboration_profile_authority::load_existing_device_did(data_dir)?
                .ok_or_else(|| anyhow::anyhow!("restored Profile device not found"))?;
        let store = Arc::new(CollaborationContactStore::new(
            data_dir,
            principal_id,
            localhost_root,
            self.network_profile(),
            &profile,
            &device_did,
        )?);
        let profile_did = profile.document().profile_did.clone();
        let mut dropped_profile_dids = Vec::new();
        {
            let mut contexts = self.lock_sync_contexts()?;
            mark_recovered_profile_root(
                &self.recovered_profile_roots,
                data_dir,
                principal_id,
                localhost_root,
            )?;
            let now = current_timestamp();
            contexts.retain(|key, context| {
                if context.store.data_root() != data_dir
                    || key.principal_id != principal_id
                    || key.localhost_root != localhost_root
                {
                    return true;
                }
                if key.profile_did != profile.document().profile_did {
                    dropped_profile_dids.push(key.profile_did.clone());
                    return false;
                }
                context.store = store.clone();
                context.profile = profile.clone();
                context.discovery_next_wake_at = now;
                context.discovery_failures = 0;
                context.direct_next_wake_at = now;
                context.direct_failures = 0;
                context.profile_next_wake_at = now;
                context.profile_failures = 0;
                #[cfg(test)]
                if context.verified_for_test {
                    return true;
                }
                ensure_sync_context_authorized(
                    &store,
                    &profile,
                    principal_id,
                    &context.session_id,
                    context.proof_binding_id.as_deref(),
                    &context.grant_id,
                    now,
                )
                .is_ok()
            });
            self.direct_messages.forget_owner_contexts_for_recovery(
                data_dir,
                principal_id,
                localhost_root,
            )?;
            self.direct_messages.register_runtime_owned_context(
                store.clone(),
                profile.clone(),
                proof_binding_id,
            )?;
            self.profile_updates.forget_owner_contexts_for_recovery(
                data_dir,
                principal_id,
                localhost_root,
            )?;
            self.profile_updates.register_runtime_owned_context(
                store,
                profile,
                proof_binding_id,
            )?;
        }
        let mut state = self.lock_client_states()?;
        state.remove(&profile_did);
        for did in &dropped_profile_dids {
            state.remove(did);
        }
        drop(state);
        let mut outbox = self.lock_profile_outbox()?;
        outbox.marks.remove(&profile_did);
        for did in &dropped_profile_dids {
            outbox.marks.remove(did);
        }
        Ok(())
    }

    /// Registers a verified principal-scoped context with the Runtime-owned
    /// collaboration worker. It only retains already-validated objects; it
    /// never creates contact, Profile, or device state.
    pub(crate) fn register_sync_context(
        &self,
        store: Arc<CollaborationContactStore>,
        profile: VerifiedCollaborationProfileDocument,
        session_id: &str,
        proof_binding_id: Option<&str>,
        grant_id: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        self.require_profile_store_match(store.as_ref(), &profile)?;
        ensure_sync_context_authorized(
            store.as_ref(),
            &profile,
            store.principal_id(),
            session_id,
            proof_binding_id,
            grant_id,
            now,
        )?;
        let key = sync_context_key(store.as_ref());
        let mut contexts = self.lock_sync_contexts()?;
        // An owner import may have restored an older Profile while this
        // registration waited. That root now follows the Profile on disk.
        ensure_recovered_profile_not_ahead_of_disk(
            &self.recovered_profile_roots,
            store.as_ref(),
            &profile,
        )?;
        if let Some(existing_key) = contexts.keys().find(|existing| {
            existing.principal_id == key.principal_id
                && existing.localhost_root == key.localhost_root
                && existing.profile_did != key.profile_did
        }) {
            anyhow::bail!(
                "discovery sync registration profile conflicts with {}",
                existing_key.profile_did
            );
        }
        if !contexts.contains_key(&key) && contexts.len() >= MAX_DISCOVERY_SYNC_CONTEXTS {
            // A removed account gives its place back now, as it does for
            // messages, and not only when a later pass reaches it.
            contexts.retain(|_, context| {
                !context.proof_binding_id.as_deref().is_some_and(|binding| {
                    crate::collaboration_direct_messages::account_is_removed(
                        &context.store,
                        binding,
                    )
                })
            });
        }
        if !contexts.contains_key(&key) && contexts.len() >= MAX_DISCOVERY_SYNC_CONTEXTS {
            anyhow::bail!("discovery sync context limit reached");
        }
        if let Some(existing) = contexts.get_mut(&key) {
            let existing_revision = existing.profile.document().revision;
            let incoming_revision = profile.document().revision;
            if incoming_revision < existing_revision {
                anyhow::bail!("discovery sync registration profile revision is stale");
            }
            let same_profile =
                signed_profile_bytes(&existing.profile)? == signed_profile_bytes(&profile)?;
            if incoming_revision == existing_revision && !same_profile {
                anyhow::bail!("discovery sync registration profile revision conflicts");
            }
            existing.store = store;
            existing.profile = profile;
            existing.session_id = session_id.to_string();
            existing.proof_binding_id = proof_binding_id.map(ToOwned::to_owned);
            existing.grant_id = grant_id.to_string();
            if incoming_revision > existing_revision {
                existing.discovery_next_wake_at = now;
                existing.discovery_failures = 0;
                existing.direct_next_wake_at = now;
                existing.direct_failures = 0;
                existing.profile_next_wake_at = now;
                existing.profile_failures = 0;
            }
            self.direct_messages.register_context(
                existing.store.clone(),
                existing.profile.clone(),
                session_id,
                proof_binding_id,
                grant_id,
                now,
            )?;
            self.profile_updates.register_context(
                existing.store.clone(),
                existing.profile.clone(),
                proof_binding_id,
            )?;
            return Ok(());
        }
        self.direct_messages.register_context(
            store.clone(),
            profile.clone(),
            session_id,
            proof_binding_id,
            grant_id,
            now,
        )?;
        self.profile_updates
            .register_context(store.clone(), profile.clone(), proof_binding_id)?;
        contexts.insert(
            key,
            DiscoverySyncContext {
                store,
                profile,
                session_id: session_id.to_string(),
                proof_binding_id: proof_binding_id.map(ToOwned::to_owned),
                grant_id: grant_id.to_string(),
                discovery_next_wake_at: now,
                discovery_failures: 0,
                direct_next_wake_at: now,
                direct_failures: 0,
                profile_next_wake_at: now,
                profile_failures: 0,
                #[cfg(test)]
                verified_for_test: false,
            },
        );
        Ok(())
    }

    /// Whether the worker sends and looks for this person.
    pub(crate) fn has_sync_context(&self, store: &CollaborationContactStore) -> bool {
        let contexts = self.lock_sync_contexts();
        contexts.is_ok_and(|contexts| contexts.contains_key(&sync_context_key(store)))
    }

    fn lock_client_states(&self) -> anyhow::Result<std::sync::MutexGuard<'_, ClientStates>> {
        self.state
            .lock()
            .map_err(|_| anyhow::anyhow!("discovery client state lock is poisoned"))
    }

    fn lock_sync_contexts(&self) -> anyhow::Result<std::sync::MutexGuard<'_, SyncContexts>> {
        self.sync_contexts
            .lock()
            .map_err(|_| anyhow::anyhow!("discovery sync context lock is poisoned"))
    }

    /// As after a restart of Home: the worker knows nobody.
    #[cfg(test)]
    pub(crate) fn forget_sync_contexts_for_test(&self) {
        self.sync_contexts.lock().unwrap().clear();
    }

    /// A local UI wake never performs delivery itself. The collaboration
    /// worker will handle the next bounded sync pass.
    pub(crate) fn wake_registered_sync(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        if self.wake_registered_sync_if_present(store, profile, now)? {
            return Ok(());
        }
        anyhow::bail!("discovery sync context is not registered");
    }

    /// A person turned Discovery on or asked for a refresh. The next worker
    /// pass retries Discovery at once, even after earlier failures; the worker
    /// cadence still bounds how often the relay is reached.
    pub(crate) fn wake_registered_discovery_now(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        if self.wake_registered_sync_inner(store, profile, now, true)? {
            return Ok(());
        }
        anyhow::bail!("discovery sync context is not registered");
    }

    pub(crate) fn wake_registered_sync_if_present(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<bool> {
        self.wake_registered_sync_inner(store, profile, now, false)
    }

    fn wake_registered_sync_inner(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
        person_requested_discovery: bool,
    ) -> anyhow::Result<bool> {
        self.require_profile_store_match(store, profile)?;
        let key = sync_context_key(store);
        let mut contexts = self.lock_sync_contexts()?;
        let Some(context) = contexts.get_mut(&key) else {
            return Ok(false);
        };
        if person_requested_discovery {
            context.discovery_failures = 0;
        }
        if context.discovery_failures == 0 {
            context.discovery_next_wake_at = now;
        }
        if context.direct_failures == 0 {
            context.direct_next_wake_at = now;
        }
        if context.profile_failures == 0 {
            context.profile_next_wake_at = now;
        }
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn registered_context_snapshot_for_test(&self) -> serde_json::Value {
        let sync = match self.sync_contexts.lock() {
            Ok(contexts) => serde_json::Value::Array(
                contexts
                    .iter()
                    .map(|(key, context)| {
                        let profile_bytes = serde_json::to_vec(context.profile.signed_envelope())
                            .expect("verified discovery Profile must serialize");
                        serde_json::json!({
                            "key": {
                                "principal_id": key.principal_id,
                                "localhost_root": key.localhost_root,
                                "profile_did": key.profile_did,
                            },
                            "profile_revision": context.profile.document().revision,
                            "profile_hash": format!(
                                "sha256:{}",
                                hex::encode(<sha2::Sha256 as sha2::Digest>::digest(profile_bytes))
                            ),
                            "authority": {
                                "kind": if context.verified_for_test {
                                    "verified_for_test"
                                } else {
                                    "session"
                                },
                                "session_id": context.session_id,
                                "proof_binding_id": context.proof_binding_id,
                                "grant_id": context.grant_id,
                            },
                            "discovery_next_wake_at": context.discovery_next_wake_at,
                            "discovery_failures": context.discovery_failures,
                            "direct_next_wake_at": context.direct_next_wake_at,
                            "direct_failures": context.direct_failures,
                            "profile_next_wake_at": context.profile_next_wake_at,
                            "profile_failures": context.profile_failures,
                        })
                    })
                    .collect(),
            ),
            Err(_) => serde_json::Value::String("poisoned".to_string()),
        };
        serde_json::json!({
            "sync": sync,
            "direct": self.direct_messages.context_snapshot_for_test(),
            "profile_updates": self.profile_updates.context_snapshot_for_test(),
        })
    }

    /// Called only by the Runtime-owned discovery sync task cadence.
    pub(crate) async fn sync_registered_contexts_once(&self, now: u64) {
        let Ok(_sync_guard) = self.sync_pass_lock.try_lock() else {
            return;
        };
        let due = match self.sync_contexts.lock() {
            Ok(mut contexts) => {
                for context in contexts.values_mut() {
                    for next_wake_at in [
                        &mut context.discovery_next_wake_at,
                        &mut context.direct_next_wake_at,
                        &mut context.profile_next_wake_at,
                    ] {
                        *next_wake_at = sync_wake_at(*next_wake_at, now);
                    }
                }
                due_sync_contexts(&contexts, now)
            }
            Err(_) => {
                tracing::warn!("discovery sync context lock is poisoned");
                return;
            }
        };
        for (key, context) in due {
            #[cfg(test)]
            let authorized = context.verified_for_test
                || ensure_sync_context_authorized(
                    context.store.as_ref(),
                    &context.profile,
                    &key.principal_id,
                    &context.session_id,
                    context.proof_binding_id.as_deref(),
                    &context.grant_id,
                    now,
                )
                .is_ok();
            #[cfg(not(test))]
            let authorized = ensure_sync_context_authorized(
                context.store.as_ref(),
                &context.profile,
                &key.principal_id,
                &context.session_id,
                context.proof_binding_id.as_deref(),
                &context.grant_id,
                now,
            )
            .is_ok();
            let generation_profile = signed_profile_bytes(&context.profile);
            let (true, Ok(generation_profile)) = (authorized, generation_profile) else {
                if let Ok(mut contexts) = self.sync_contexts.lock() {
                    contexts.remove(&key);
                }
                continue;
            };
            let discovery_result = if context.discovery_next_wake_at <= now {
                match self
                    .refresh(context.store.as_ref(), &context.profile, now)
                    .await
                {
                    Ok(_) => Some(true),
                    Err(err) => {
                        tracing::debug!(
                            failures = context.discovery_failures,
                            error = %format!("{err:#}"),
                            "discovery relay pass failed"
                        );
                        Some(false)
                    }
                }
            } else {
                None
            };
            let direct_result = if context.direct_next_wake_at <= now {
                // An older Home does not take an acceptance this way, so one
                // that is not confirmed is no failure of this pass.
                if let Err(err) = self.hand_over_acceptances(context.store.as_ref()).await {
                    tracing::debug!(
                        error = %format!("{err:#}"),
                        "contact acceptance is not confirmed yet; Home will try again"
                    );
                }
                let retried = self
                    .direct_messages
                    .retry_pending(&key.profile_did, now)
                    .await
                    .is_ok();
                // Unsettled removals ride the same cadence: deliver the exact
                // signed revocation until the peer's device acknowledges it,
                // re-minting only once an envelope's own lifetime lapses.
                let revoked = self
                    .retry_contact_revocations(context.store.as_ref(), &context.profile, now)
                    .await
                    .is_ok();
                Some(retried && revoked)
            } else {
                None
            };
            let profile_result = if context.profile_next_wake_at <= now {
                // A contact on an earlier version does not know this call, so
                // one who does not confirm is no failure of this pass.
                if let Err(err) = self
                    .profile_updates
                    .tell_renewal_key(&key.profile_did)
                    .await
                {
                    tracing::debug!(
                        error = %format!("{err:#}"),
                        "the renewal key could not be told"
                    );
                }
                Some(
                    self.profile_updates
                        .announce_pending(&key.profile_did, now)
                        .await
                        .is_ok(),
                )
            } else {
                None
            };
            let Ok(mut contexts) = self.sync_contexts.lock() else {
                tracing::warn!("discovery sync context lock is poisoned");
                return;
            };
            let Some(current) = contexts.get_mut(&key) else {
                continue;
            };
            let current_profile = signed_profile_bytes(&current.profile);
            if current.session_id != context.session_id
                || current.proof_binding_id != context.proof_binding_id
                || current.grant_id != context.grant_id
                || current_profile.as_ref().ok() != Some(&generation_profile)
            {
                continue;
            }
            if let Some(success) = discovery_result {
                let enabled = current.store.discovery_enabled();
                let cadence = match enabled {
                    Ok(true) => DISCOVERY_SYNC_ENABLED_CADENCE_SECS,
                    Ok(false) => DISCOVERY_SYNC_IDLE_CADENCE_SECS,
                    Err(_) => DISCOVERY_SYNC_MAX_BACKOFF_SECS,
                };
                update_sync_schedule(
                    &mut current.discovery_next_wake_at,
                    &mut current.discovery_failures,
                    success,
                    cadence,
                    now,
                );
                if !success && matches!(enabled, Ok(true)) {
                    current.discovery_next_wake_at = current
                        .discovery_next_wake_at
                        .min(now.saturating_add(DISCOVERY_SYNC_ENABLED_MAX_BACKOFF_SECS));
                }
                if success && matches!(enabled, Ok(true)) {
                    let connecting = self
                        .lock_client_states()
                        .ok()
                        .and_then(|states| {
                            states
                                .get(current.store.local_profile_did())
                                .map(|state| state.connecting)
                        })
                        .unwrap_or(false);
                    if connecting {
                        current.discovery_next_wake_at = now;
                    }
                }
            }
            if let Some(success) = direct_result {
                update_sync_schedule(
                    &mut current.direct_next_wake_at,
                    &mut current.direct_failures,
                    success,
                    DIRECT_SYNC_CADENCE_SECS,
                    now,
                );
            }
            if let Some(success) = profile_result {
                update_sync_schedule(
                    &mut current.profile_next_wake_at,
                    &mut current.profile_failures,
                    success,
                    PROFILE_SYNC_CADENCE_SECS,
                    now,
                );
            }
        }
        // Messages that wait for a friend's Home go on without a session: the
        // person gave the order when they sent them.
        self.direct_messages.deliver_waiting(now);
        self.direct_messages.deliver_app_messages(now);
        // Custody deliveries are Runtime-owned like their receiving side: a
        // node's decision reaches an owner who comes back online even when
        // nobody on the node has a Home session open.
        if let Err(err) = self.custody_messages.deliver_pending(now).await {
            tracing::debug!(error = %format!("{err:#}"), "custody delivery pass incomplete");
        }
    }

    #[cfg(test)]
    pub(crate) async fn status(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        self.local_status(store, profile, now)
    }

    pub(crate) fn local_status(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        self.require_profile_store_match(store, profile)?;
        self.status_from_state(store, now)
    }

    /// Derives one summary projection without inserting, pruning, or updating
    /// the principal's transient discovery client state.
    pub(crate) fn read_only_status(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        self.require_profile_store_match(store, profile)?;
        let snapshot = store.read_only_snapshot()?;
        self.read_only_status_from_snapshot(&snapshot, profile, now)
    }
    pub(crate) fn read_only_status_from_snapshot(
        &self,
        snapshot: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        let store = snapshot.store();
        let profile_did = self.require_profile_store_match(store, profile)?;
        let enabled = snapshot.discovery_enabled()? && self.community_joined();
        let stored_current =
            self.cached_published_advertisement(snapshot.published_local_advertisement(now)?, now)?;
        let states = self.lock_client_states()?;
        let mut state = states.get(profile_did).cloned().unwrap_or_default();
        normalize_client_state_for_status(&mut state, enabled, stored_current.as_ref(), now);
        let mut status =
            project_discovery_status(&state, enabled, snapshot.pending_incoming_requests(now)?)?;
        status.community_paused = !self.community_joined();
        if status.community_paused {
            status.available = false;
        }
        Ok(status)
    }

    /// Leaves this principal's Discovery as a finished relay pass would: on,
    /// with a published current advertisement and the given verified
    /// advertisements visible. Gateway tests have no relay to reach.
    #[cfg(test)]
    pub(crate) fn seed_visible_discovery_for_test(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        visible: Vec<Vec<u8>>,
        now: u64,
    ) -> anyhow::Result<()> {
        let profile_did = self.require_profile_store_match(store, profile)?;
        store.set_discovery_enabled(true, now)?;
        if store.published_local_advertisement(now)?.is_none() {
            let current = self.authority.prepare_advertisement(profile, now)?;
            store.store_local_advertisement(&current, now)?;
        }
        let mut states = self.lock_client_states()?;
        let state = client_state_mut(&mut states, profile_did)?;
        for envelope_bytes in visible {
            let verified = verify_collaboration_discovery_advertisement(
                &envelope_bytes,
                &self.authority.profile,
                now,
            )?;
            state.visible_advertisements.insert(
                verified.profile_did().to_string(),
                CachedAdvertisement {
                    envelope_bytes,
                    verified,
                },
            );
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn client_state_snapshot_for_test(&self) -> serde_json::Value {
        let Ok(states) = self.state.lock() else {
            return serde_json::Value::String("poisoned".to_string());
        };
        serde_json::Value::Array(
            states
                .iter()
                .map(|(profile_did, state)| {
                    serde_json::json!({
                        "profile_did": profile_did,
                        "current": state.current_advertisement.as_ref().map(|cached| {
                            cached.verified.message().envelope_sha256()
                        }),
                        "visible": state.visible_advertisements.iter().map(|(key, cached)| {
                            (key, cached.verified.message().envelope_sha256())
                        }).collect::<Vec<_>>(),
                        "heads": state.observed_profile_heads.iter().map(|(key, head)| {
                            (key, head.revision, &head.profile_envelope_sha256, head.observed_at)
                        }).collect::<Vec<_>>(),
                        "remote_visibility_may_remain_until": state.remote_visibility_may_remain_until,
                        "transport_available": state.transport_available,
                    })
                })
                .collect(),
        )
    }

    pub(crate) async fn set_enabled(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        enabled: bool,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        let profile_did = self.require_profile_store_match(store, profile)?;
        if enabled {
            store.set_discovery_enabled(true, now)?;
            let mut states = self.lock_client_states()?;
            let state = client_state_mut(&mut states, profile_did)?;
            state.current_advertisement = None;
            state.remote_visibility_may_remain_until = None;
            state.transport_available = false;
            state.connecting = true;
        } else {
            store.set_discovery_enabled(false, now)?;
            let current = {
                let mut states = self.lock_client_states()?;
                let state = client_state_mut(&mut states, profile_did)?;
                let current = state.current_advertisement.take();
                state.visible_advertisements.clear();
                current
            }
            .or(self.stored_published_local_advertisement(store, now)?);
            let remote_visibility_may_remain_until = current
                .as_ref()
                .map(|current| current.verified.message().envelope().payload.expires_at);
            let mut states = self.lock_client_states()?;
            let state = client_state_mut(&mut states, profile_did)?;
            state.remote_visibility_may_remain_until = remote_visibility_may_remain_until;
            state.transport_available = false;
            state.connecting = false;
        }
        self.status_from_state(store, now)
    }

    pub(crate) async fn refresh(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        let Some(membership) = self.community_membership.as_ref() else {
            return self.refresh_joined(store, profile, now).await;
        };
        let mut joined = membership.subscribe();
        if !*joined.borrow_and_update() {
            return self.local_status(store, profile, now);
        }
        tokio::select! {
            biased;
            _ = joined.changed() => self.local_status(store, profile, now),
            result = self.refresh_joined(store, profile, now) => result,
        }
    }

    async fn refresh_joined(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        let profile_did = self.require_profile_store_match(store, profile)?;
        let enabled = store.discovery_enabled()?;
        // Expiry ends the bounded relay exposure. Keep any referenced signed
        // advertisement as immutable request/decision evidence, but clear the
        // published/pending pointer before deciding whether to renew it.
        store.clear_expired_published_local_advertisement(now)?;
        let stored_current = self.stored_published_local_advertisement(store, now)?;
        // Requests by DID do not depend on Discovery: anyone holding this
        // Profile's DID may ask, so its mailboxes are read on every joined
        // pass. A failure here never marks Discovery unavailable.
        if let Err(err) = self.sync_profile_contacts(store, profile, now).await {
            tracing::debug!(
                error = %format!("{err:#}"),
                "Profile contact relay pass failed; retrying on the next pass"
            );
        }
        let has_pending_outbox = !store
            .resendable_outgoing_contact_requests(now, 1)?
            .is_empty()
            || !store.resendable_contact_decisions(now, 1)?.is_empty();
        if !enabled && stored_current.is_none() && !has_pending_outbox {
            return self.status_from_state(store, now);
        }
        let outbox_result = if has_pending_outbox || enabled {
            self.resubmit_pending_outbox(store, now).await
        } else {
            Ok(())
        };
        let mailbox_result = if has_pending_outbox || enabled || stored_current.is_some() {
            self.poll_mailboxes(store, profile, now).await
        } else {
            Ok(())
        };
        // The outbox retries on every pass; a refused item is not a relay
        // outage, so it neither blocks the query nor reads as unavailable.
        if let Err(err) = outbox_result {
            tracing::debug!(
                error = %format!("{err:#}"),
                "discovery relay outbox delivery failed; retrying on the next pass"
            );
        }
        if let Err(err) = mailbox_result {
            self.set_transport_available(profile_did, false)?;
            return Err(err.context("discovery relay mailbox delivery failed"));
        }
        let maybe_current =
            match self.current_or_renewed_local_advertisement_if_enabled(store, profile, now) {
                Ok(current) => current,
                Err(err) => {
                    // Without a listing nobody finds this person, so Public
                    // does not read as on.
                    self.set_transport_available(profile_did, false)?;
                    return Err(err.context("discovery listing is unavailable"));
                }
            };
        if let Some(cached) = maybe_current {
            let response = self
                .invoke_bootstrap(
                    "query",
                    serde_json::to_value(DiscoveryProviderQueryRequest {
                        op: "query".to_string(),
                        advertisement: encode_bytes(&cached.envelope_bytes),
                    })?,
                )
                .await;
            match response {
                Ok(response) => {
                    let query: DiscoveryProviderAdvertisementResponse =
                        match serde_json::from_value(response) {
                            Ok(query) => query,
                            Err(_) => {
                                self.mark_query_unavailable(profile_did, cached.clone())?;
                                anyhow::bail!("invalid discovery query response");
                            }
                        };
                    if query.status != "ok" {
                        self.mark_query_unavailable(profile_did, cached.clone())?;
                        anyhow::bail!("discovery query returned an error");
                    }
                    let advertisements =
                        match decode_advertisement_response(&self.authority.profile, &query, now) {
                            Ok(advertisements) => advertisements,
                            Err(_) => {
                                self.mark_query_unavailable(profile_did, cached.clone())?;
                                anyhow::bail!("invalid discovery query response");
                            }
                        };
                    let mut states = self.lock_client_states()?;
                    let state = client_state_mut(&mut states, profile_did)?;
                    state.current_advertisement = Some(cached);
                    apply_decoded_advertisements(state, advertisements, true)?;
                }
                Err(_) => {
                    let mut states = self.lock_client_states()?;
                    let state = client_state_mut(&mut states, profile_did)?;
                    state.current_advertisement = Some(cached);
                    state.transport_available = false;
                    state.connecting = false;
                    anyhow::bail!("discovery relay query failed");
                }
            }
        } else if let Some(current) = stored_current {
            let withdrawal = self.authority.prepare_withdrawal(&current.verified, now)?;
            match self
                .invoke_bootstrap(
                    "withdraw",
                    serde_json::to_value(DiscoveryProviderWithdrawalRequest {
                        op: "withdraw".to_string(),
                        withdrawal: encode_bytes(&withdrawal),
                    })?,
                )
                .await
            {
                Ok(response) => {
                    match serde_json::from_value(response) {
                        Ok(DiscoveryProviderStatusResponse { status, .. }) if status == "ok" => {}
                        _ => {
                            self.mark_withdrawal_unavailable(profile_did, &current)?;
                            anyhow::bail!("discovery relay withdrawal failed");
                        }
                    }
                    store.settle_published_local_advertisement_withdrawal(
                        current.verified.message().envelope_sha256(),
                        now,
                    )?;
                    #[cfg(all(test, unix))]
                    if let Ok(pause) = WITHDRAWAL_PAUSE.try_with(Arc::clone) {
                        pause.reached.notify_one();
                        pause.resume.notified().await;
                    }
                    let mut states = self.lock_client_states()?;
                    let enabled_now = store.discovery_enabled()?;
                    let state = client_state_mut(&mut states, profile_did)?;
                    state.remote_visibility_may_remain_until = None;
                    if enabled_now {
                        // Public was turned on while this withdrawal ran. The
                        // listing is gone, so stay connecting until it is
                        // published again.
                        state.transport_available = false;
                        state.connecting = true;
                    } else {
                        state.transport_available = true;
                        state.connecting = false;
                    }
                    drop(states);
                    if enabled_now {
                        let _ = self.wake_registered_discovery_now(store, profile, now);
                    }
                }
                Err(_) => {
                    self.mark_withdrawal_unavailable(profile_did, &current)?;
                    anyhow::bail!("discovery relay withdrawal failed");
                }
            }
        }
        self.status_from_state(store, now)
    }

    /// Queues one contact request addressed to `recipient_profile_did`, with
    /// or without Discovery. It only records intent; the outbox delivers it
    /// through the Community relay and the recipient decides in Inbox.
    /// `seen_device_dids` are the device DIDs this Home knows from Community
    /// (presence and signed posts); they, and every device DID in a signed
    /// Profile the contact store holds, are refused.
    /// Refusals are `ProfileContactRequestRefusal` errors, so a caller can
    /// downcast them for the exact text a person sees.
    pub(crate) async fn send_profile_contact_request(
        &self,
        store: &CollaborationContactStore,
        recipient_profile_did: &str,
        seen_device_dids: &[String],
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<ProfileContactRequestOutcome> {
        let recipient = (recipient_profile_did, None);
        self.send_profile_contact_request_to_key(store, recipient, seen_device_dids, profile, now)
            .await
    }

    /// The same to an ID that names a key. From then on no other key counts for
    /// that ID here, whoever answers; also when it needs no request. What is
    /// refused leaves nothing about the key behind.
    pub(crate) async fn send_profile_contact_request_to_key(
        &self,
        store: &CollaborationContactStore,
        (recipient_profile_did, key_did): (&str, Option<&str>),
        seen_device_dids: &[String],
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<ProfileContactRequestOutcome> {
        let recipient_profile_did = recipient_profile_did.trim();
        let did = recipient_profile_did;
        if self.is_own_profile_did(store, did, seen_device_dids, profile, now)? {
            return Ok(ProfileContactRequestOutcome::OwnProfile);
        }
        let _guard = self
            .intent_mutex
            .lock()
            .map_err(|_| anyhow::anyhow!("discovery intent lock is poisoned"))?;
        let membership = self.community_membership.as_ref();
        let (_community_choice, settled) = match membership.map(|it| (it, it.lock_joined())) {
            // Nothing goes out to a contact, so the key in their ID counts here
            // without Community too.
            Some((membership, Err(_))) if !membership.joined() => {
                let contact = self.accepted_profile_contact(store, did, now)?;
                let contact = contact.ok_or(ProfileContactRequestRefusal::CommunityLeft)?;
                (None, Some(contact))
            }
            choice => {
                let guard = choice.map(|(_, guard)| guard).transpose()?;
                let settled = self.settled_profile_contact_request(store, did, now)?;
                (guard, settled)
            }
        };
        if let Some(outcome) = settled {
            let Some(key_did) = key_did else {
                return Ok(outcome);
            };
            store.expect_identity_key(recipient_profile_did, key_did, now)?;
            // A contact may wait for that key now.
            let since = self.known_profile_contact(store, recipient_profile_did, now)?;
            return Ok(since.unwrap_or(outcome));
        }
        let created_at = store
            .read_only_snapshot()?
            .new_request_time(recipient_profile_did, now)?;
        let request = self.authority.prepare_profile_contact_request(
            recipient_profile_did,
            profile,
            created_at,
        )?;
        store.record_outgoing_profile_contact_request_to_key(&request, key_did, now)?;
        Ok(ProfileContactRequestOutcome::Requested)
    }

    /// What a request by Profile DID would meet now, by the checks that
    /// [`Self::send_profile_contact_request`] makes: `None` when one would
    /// be queued. Nothing is written about that DID. What needs no request is
    /// answered at once; for the rest the Community node is asked before any
    /// limit is looked at, as before sending, so both give one answer.
    pub(crate) async fn look_up_profile_contact(
        &self,
        store: &CollaborationContactStore,
        recipient_profile_did: &str,
        seen_device_dids: &[String],
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<Option<ProfileContactRequestOutcome>> {
        let did = recipient_profile_did.trim();
        if self.is_own_profile_did(store, did, seen_device_dids, profile, now)? {
            return Ok(Some(ProfileContactRequestOutcome::OwnProfile));
        }
        if let Some(outcome) = self.known_profile_contact(store, did, now)? {
            return Ok(Some(outcome));
        }
        self.check_profile_relay_support(store, profile, now).await;
        // Again, because this Home may have left Community meanwhile.
        self.is_own_profile_did(store, did, seen_device_dids, profile, now)?;
        let outcome = self.settled_profile_contact_request(store, did, now)?;
        if outcome.is_none() {
            store.read_only_snapshot()?.new_request_time(did, now)?;
        }
        Ok(outcome)
    }

    /// Whether the DID is this Home's own Profile. One that is no Profile DID,
    /// and any but a contact's while this Home is out of Community, is refused.
    fn is_own_profile_did(
        &self,
        store: &CollaborationContactStore,
        recipient_profile_did: &str,
        seen_device_dids: &[String],
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<bool> {
        if !recipient_profile_did.starts_with("did:key:z")
            || crate::crypto::decode_did_key(recipient_profile_did).is_err()
        {
            return Err(ProfileContactRequestRefusal::InvalidProfileId.into());
        }
        let profile_did = self.require_profile_store_match(store, profile)?;
        if recipient_profile_did == profile_did {
            return Ok(true);
        }
        if recipient_profile_did == self.authority.local_device_did() {
            return Err(ProfileContactRequestRefusal::OwnDeviceId.into());
        }
        if seen_device_dids
            .iter()
            .any(|did| did == recipient_profile_did)
            || store
                .read_only_snapshot()?
                .known_device_dids()
                .contains(recipient_profile_did)
        {
            return Err(ProfileContactRequestRefusal::OtherHomeDeviceId.into());
        }
        let did = recipient_profile_did;
        if !self.community_joined() && self.accepted_profile_contact(store, did, now)?.is_none() {
            return Err(ProfileContactRequestRefusal::CommunityLeft.into());
        }
        Ok(false)
    }

    /// The outcome when nothing needs sending to this Profile, and `None` when
    /// a request may be queued. One that could not go out is refused.
    fn settled_profile_contact_request(
        &self,
        store: &CollaborationContactStore,
        recipient_profile_did: &str,
        now: u64,
    ) -> anyhow::Result<Option<ProfileContactRequestOutcome>> {
        if let Some(outcome) = self.known_profile_contact(store, recipient_profile_did, now)? {
            return Ok(Some(outcome));
        }
        if self.profile_contact_delivery_unavailable() {
            return Err(ProfileContactRequestRefusal::Undeliverable.into());
        }
        if store.waiting_outgoing_profile_request_count(now)?
            >= crate::collaboration_contact_store::MAX_WAITING_OUTGOING_PROFILE_REQUESTS
        {
            return Err(ProfileContactRequestRefusal::TooManyWaiting.into());
        }
        Ok(None)
    }

    /// True while the Community node refuses the Profile-contact operations
    /// as unsupported: requests by DID would not be delivered, so sending is
    /// refused and People says so on the waiting rows.
    pub(crate) fn profile_contact_delivery_unavailable(&self) -> bool {
        self.profile_relay_support
            .load(std::sync::atomic::Ordering::SeqCst)
            == PROFILE_RELAY_UNSUPPORTED
    }

    /// As if the Community node had refused the Profile-contact operations.
    #[cfg(test)]
    pub(crate) fn set_profile_relay_unsupported_for_test(&self) {
        self.profile_relay_support.store(
            PROFILE_RELAY_UNSUPPORTED,
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    /// Before the first request by DID since this Runtime started, reads this
    /// Profile's own request mailbox, twice if the first read fails while the
    /// node answers v1 Discovery, so a Community node that refuses the
    /// operations is known before anything is queued. After any answer the
    /// regular passes keep the support state current. An unreachable node
    /// leaves it unknown and the request is queued as usual.
    pub(crate) async fn check_profile_relay_support(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) {
        // Both rounds and the pause fit within Chat's ten seconds.
        // Silence leaves delivery support unknown.
        let limit = std::time::Duration::from_secs(2);
        for attempt in 0..2 {
            let support = self
                .profile_relay_support
                .load(std::sync::atomic::Ordering::SeqCst);
            if !matches!(
                support,
                PROFILE_RELAY_SUPPORT_UNKNOWN | PROFILE_RELAY_SUSPECT
            ) || !self.community_joined()
                || (attempt > 0 && support != PROFILE_RELAY_SUSPECT)
            {
                return;
            }
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(
                    PROFILE_RELAY_RECHECK_MILLIS,
                ))
                .await;
            }
            let kind = CollaborationDiscoveryMailboxKind::Requests;
            let poll = self.poll_profile_mailbox(store, profile, kind, now);
            let Ok(polled) = tokio::time::timeout(limit, poll).await else {
                return;
            };
            self.note_profile_relay_result(&polled);
            if polled.is_err() {
                let probe = self.note_profile_poll_refused(profile, now);
                if tokio::time::timeout(limit, probe).await.is_err() {
                    return;
                }
            }
        }
    }

    /// Records a relay answer to a Profile-contact operation: any success
    /// says the Community node supports them. A failure alone says nothing,
    /// because Carrier hides a peer's error text; see
    /// `note_profile_poll_refused`.
    fn note_profile_relay_result<T>(&self, result: &anyhow::Result<T>) {
        if result.is_ok() {
            self.profile_relay_support
                .store(PROFILE_RELAY_SUPPORTED, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// After this Profile's own mailbox poll failed: if the same node answers
    /// the v1 Discovery poll, which every release has, it is reachable and
    /// may not know the Profile-contact operations. Twice in a row says it is
    /// older than 0.8.0; once may be a passing failure. If the v1 poll fails
    /// too, the node is unreachable, nothing is learned and the run restarts.
    async fn note_profile_poll_refused(
        &self,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) {
        let answered = async {
            let poll = self.authority.prepare_mailbox_poll(
                profile,
                CollaborationDiscoveryMailboxKind::Requests,
                now,
            )?;
            let response = self
                .invoke_bootstrap(
                    "poll_requests",
                    serde_json::to_value(DiscoveryProviderMailboxPollRequest {
                        op: "poll_requests".to_string(),
                        poll: encode_bytes(&poll),
                    })?,
                )
                .await?;
            let response: DiscoveryProviderMailboxResponse = serde_json::from_value(response)?;
            anyhow::ensure!(response.status == "ok", "v1 mailbox poll failed");
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let support = &self.profile_relay_support;
        let ordering = std::sync::atomic::Ordering::SeqCst;
        let next = match (answered.is_ok(), support.load(ordering)) {
            (true, PROFILE_RELAY_SUSPECT | PROFILE_RELAY_UNSUPPORTED) => PROFILE_RELAY_UNSUPPORTED,
            (true, _) => PROFILE_RELAY_SUSPECT,
            (false, PROFILE_RELAY_SUSPECT) => PROFILE_RELAY_SUPPORT_UNKNOWN,
            (false, current) => current,
        };
        support.store(next, ordering);
    }

    /// One pass of the Profile-contact plane, run on every joined pass
    /// whatever the Discovery setting: read the mailboxes (that of answers only
    /// while a question waits, also an expired one, or the other read failed),
    /// then send what the relay does not hold yet. A restarted relay's new epoch
    /// thus puts items back in time. They rotate, least recently attempted first.
    /// A bad entry is skipped.
    async fn sync_profile_contacts(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        let mut first_failure = None;
        let waits = store.waiting_outgoing_profile_request_count(0);
        let requests = self
            .poll_profile_mailbox(
                store,
                profile,
                CollaborationDiscoveryMailboxKind::Requests,
                now,
            )
            .await;
        self.note_profile_relay_result(&requests);
        // A failed read is judged only after the other mailbox was asked too, so
        // what the node is taken for does not hang on whether a question waits.
        let answers = if requests.is_err() || waits.unwrap_or(1) > 0 {
            let kind = CollaborationDiscoveryMailboxKind::Decisions;
            Some(self.poll_profile_mailbox(store, profile, kind, now).await)
        } else {
            None
        };
        if let Some(answers) = &answers {
            self.note_profile_relay_result(answers);
        }
        if requests.is_err() && !matches!(answers, Some(Ok(()))) {
            self.note_profile_poll_refused(profile, now).await;
        }
        for polled in [Some(requests), answers].into_iter().flatten() {
            if let Err(err) = polled {
                first_failure.get_or_insert(err);
            }
        }
        let profile_did = profile.document().profile_did.as_str();
        let outbox_key = |kind: &str, request: &[u8]| {
            format!(
                "{kind}:{}",
                elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                    request
                )
            )
        };
        let requests = store
            .resendable_outgoing_profile_contact_requests(now)?
            .into_iter()
            .map(|request| (outbox_key("request", &request), request))
            .collect::<Vec<_>>();
        let decisions = store
            .resendable_profile_contact_decisions(now)?
            .into_iter()
            .map(|decision| (outbox_key("decision", &decision.request), decision))
            .collect::<Vec<_>>();
        let live = requests
            .iter()
            .map(|(key, _)| key.clone())
            .chain(decisions.iter().map(|(key, _)| key.clone()))
            .collect::<HashSet<_>>();
        let (requests, decisions) = {
            let mut outbox = self.lock_profile_outbox()?;
            (
                outbox.due(
                    profile_did,
                    requests,
                    &live,
                    MAX_PROFILE_REQUEST_SENDS_PER_SYNC,
                ),
                outbox.due(
                    profile_did,
                    decisions,
                    &live,
                    MAX_DISCOVERY_OUTBOX_SENDS_PER_SYNC,
                ),
            )
        };
        let sealed = crate::sealed::is_on(store.data_root());
        for (key, request) in requests {
            let (op, request) = if sealed {
                let to = addressed_to(&request)?.recipient.id;
                let key = store.key_to_write_to(&to)?;
                let letter = letterbox::ContactLetter::Request(request).seal(&to, &key)?;
                (letterbox::LEAVE, letter)
            } else {
                let request = serde_json::to_value(DiscoveryProviderContactRequest {
                    op: PROFILE_CONTACT_SEND_OP.to_string(),
                    request: encode_bytes(&request),
                })?;
                (PROFILE_CONTACT_SEND_OP, request)
            };
            let sent = self.submit_profile_contact_operation(op, request).await;
            if let Err(err) = self.record_profile_outbox_attempt(profile_did, &key, sent) {
                first_failure.get_or_insert(err);
            }
        }
        for (key, decision) in decisions {
            let (op, request) = if sealed {
                let to = addressed_to(&decision.request)?.sender_profile_did;
                let letter = letterbox::ContactLetter::Decision {
                    receipt: decision.receipt,
                    recipient_profile: decision.recipient_profile,
                };
                (
                    letterbox::LEAVE,
                    letter.seal(&to, &store.key_to_write_to(&to)?)?,
                )
            } else {
                let request = serde_json::to_value(DiscoveryProviderProfileDecisionRequest {
                    op: PROFILE_CONTACT_DECISION_OP.to_string(),
                    request: encode_bytes(&decision.request),
                    receipt: encode_bytes(&decision.receipt),
                    recipient_profile: encode_bytes(&decision.recipient_profile),
                })?;
                (PROFILE_CONTACT_DECISION_OP, request)
            };
            let sent = self.submit_profile_contact_operation(op, request).await;
            if let Err(err) = self.record_profile_outbox_attempt(profile_did, &key, sent) {
                first_failure.get_or_insert(err);
            }
        }
        match first_failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn lock_profile_outbox(
        &self,
    ) -> anyhow::Result<std::sync::MutexGuard<'_, ProfileContactOutbox>> {
        self.profile_outbox
            .lock()
            .map_err(|_| anyhow::anyhow!("Profile contact outbox lock is poisoned"))
    }

    /// Sends one Profile-contact operation; the relay's epoch on success.
    async fn submit_profile_contact_operation(
        &self,
        op: &str,
        request: serde_json::Value,
    ) -> anyhow::Result<String> {
        let response = self.invoke_bootstrap(op, request).await?;
        match serde_json::from_value::<DiscoveryProviderProfileAcceptedResponse>(response) {
            Ok(accepted) if accepted.status == "ok" => Ok(accepted.data.relay_epoch),
            _ => anyhow::bail!("Profile contact relay did not accept {op}"),
        }
    }

    /// Records one outbox attempt: accepted items leave the outbox until the
    /// relay's epoch changes; a refusal is returned for the pass result.
    fn record_profile_outbox_attempt(
        &self,
        profile_did: &str,
        key: &str,
        sent: anyhow::Result<String>,
    ) -> anyhow::Result<()> {
        self.note_profile_relay_result(&sent);
        let mut outbox = self.lock_profile_outbox()?;
        match sent {
            Ok(relay_epoch) => {
                outbox.observe_relay_epoch(&relay_epoch);
                outbox.record_attempt(profile_did, key, true);
                Ok(())
            }
            Err(err) => {
                outbox.record_attempt(profile_did, key, false);
                Err(err)
            }
        }
    }

    /// Takes the letters that wait for this Profile. One that cannot be
    /// recorded now stays at the node and is tried again until its day is over.
    async fn take_letters(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        let poll = self.authority.prepare_profile_mailbox_poll(
            profile,
            CollaborationDiscoveryMailboxKind::Requests,
            now,
        )?;
        let profile_did = &profile.document().profile_did;
        let known = self
            .lock_profile_outbox()?
            .letters_done
            .get(profile_did)
            .cloned();
        let question = letterbox::TakeLetters {
            op: letterbox::TAKE.to_string(),
            poll: encode_bytes(&poll),
            done: known.unwrap_or_default(),
        };
        let taken = self
            .invoke_bootstrap(letterbox::TAKE, serde_json::to_value(question)?)
            .await?;
        let taken: letterbox::TakenLetters =
            serde_json::from_value(taken).context("invalid answer about letters")?;
        anyhow::ensure!(taken.status == "ok", "the letters are not available");
        let mut done = Vec::new();
        for waiting in taken.letters {
            let letter = letterbox::ContactLetter::open(store, &waiting.letter);
            let recorded = letter.and_then(|letter| match letter {
                Some(letter) => self.record_letter(store, &letter, now),
                None => Ok(()),
            });
            match recorded {
                Ok(()) => done.push(waiting.id),
                Err(err) => {
                    tracing::info!(error = %format!("{err:#}"), "a letter was not dealt with")
                }
            }
        }
        let mut outbox = self.lock_profile_outbox()?;
        outbox.observe_relay_epoch(&taken.relay_epoch);
        outbox.letters_done.insert(profile_did.clone(), done);
        Ok(())
    }

    /// Records what a letter says. The node cannot check what it keeps, so
    /// anybody can leave something there that is no request and no answer. That
    /// counts as dealt with, and its place at the node is free for others. Only
    /// what the right person signed, and this Home can still record, is kept.
    fn record_letter(
        &self,
        store: &CollaborationContactStore,
        letter: &letterbox::ContactLetter,
        now: u64,
    ) -> anyhow::Result<()> {
        use letterbox::ContactLetter::{Decision, Request};
        let recorded = match letter {
            Request(request) => store.record_incoming_profile_contact_request(request, now),
            Decision {
                receipt,
                recipient_profile,
            } => store.record_profile_contact_decision(receipt, recipient_profile, now),
        };
        let Err(error) = recorded else {
            return Ok(());
        };
        // The node serves Homes whose clocks differ from its own by this much,
        // so two of them can be twice that apart. What this Home can record in
        // a moment is not thrown away.
        let soon = now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS);
        let network = &self.authority.profile;
        let means_something = match letter {
            Request(request) => {
                verify_collaboration_profile_contact_request(request, network, soon)
                    .is_ok_and(|asked| asked.recipient_profile_did() == store.local_profile_did())
            }
            Decision {
                receipt,
                recipient_profile,
            } => {
                let open = store.resendable_outgoing_profile_contact_requests(now)?;
                verify_contact_decision_profile(recipient_profile).is_ok_and(|(_, profile)| {
                    open.iter().any(|own| {
                        verify_collaboration_profile_contact_request(own, network, now)
                            .and_then(|own| {
                                verify_collaboration_profile_contact_decision_receipt(
                                    receipt, &own, &profile, soon,
                                )
                            })
                            .is_ok()
                    })
                })
            }
        };
        if means_something {
            return Err(error);
        }
        tracing::info!(error = %format!("{error:#}"), "a letter that says nothing was let go");
        Ok(())
    }

    async fn poll_profile_mailbox(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        kind: CollaborationDiscoveryMailboxKind,
        now: u64,
    ) -> anyhow::Result<()> {
        // Contacts whose Homes do not seal leave their requests as before, so
        // both places are asked.
        if kind == CollaborationDiscoveryMailboxKind::Requests
            && crate::sealed::is_on(store.data_root())
        {
            self.take_letters(store, profile, now).await?;
        }
        let poll = self
            .authority
            .prepare_profile_mailbox_poll(profile, kind, now)?;
        let response = self
            .invoke_bootstrap(
                PROFILE_CONTACT_POLL_OP,
                serde_json::to_value(DiscoveryProviderMailboxPollRequest {
                    op: PROFILE_CONTACT_POLL_OP.to_string(),
                    poll: encode_bytes(&poll),
                })?,
            )
            .await?;
        let response: DiscoveryProviderProfileMailboxResponse =
            serde_json::from_value(response).context("invalid Profile contact mailbox response")?;
        if response.status != "ok" {
            anyhow::bail!("Profile contact mailbox returned an error");
        }
        self.lock_profile_outbox()?
            .observe_relay_epoch(&response.data.relay_epoch);
        for request in response.data.requests {
            let recorded = decode_bytes(&request, "Profile contact request")
                .and_then(|bytes| store.record_incoming_profile_contact_request(&bytes, now));
            if let Err(err) = recorded {
                tracing::info!(
                    error = %format!("{err:#}"),
                    "skipped a contact request from the Profile contact mailbox"
                );
            }
        }
        for decision in response.data.decisions {
            let recorded =
                decode_bytes(&decision.receipt, "Profile contact decision").and_then(|receipt| {
                    let recipient_profile =
                        decode_bytes(&decision.recipient_profile, "Profile contact decision")?;
                    store.record_profile_contact_decision(&receipt, &recipient_profile, now)
                });
            if let Err(err) = recorded {
                tracing::info!(
                    error = %format!("{err:#}"),
                    "skipped a decision from the Profile contact mailbox"
                );
            }
        }
        Ok(())
    }

    /// Asks a person chosen from `Public now`. The request goes to their DID:
    /// it does not end with the listing it was chosen from, which lasts ten
    /// minutes and is replaced before that. A Community node older than 0.8.0
    /// does not carry requests by DID, and there it is bound to the listing.
    pub(crate) async fn request_listed_person(
        &self,
        store: &CollaborationContactStore,
        advertisement_id: &str,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        let listed =
            self.state
                .lock()
                .map_err(|_| anyhow::anyhow!("discovery client state lock is poisoned"))?
                .get(profile.document().profile_did.as_str())
                .and_then(|state| {
                    state.visible_advertisements.values().find(|listed| {
                        listed.verified.message().envelope_sha256() == advertisement_id
                    })
                })
                .map(|listed| {
                    (
                        listed.verified.profile_did().to_string(),
                        listed.verified.display_name().to_string(),
                    )
                });
        if let Some((profile_did, name)) = listed.filter(|_| self.community_joined()) {
            self.check_profile_relay_support(store, profile, now).await;
            if !self.profile_contact_delivery_unavailable() {
                self.send_profile_contact_request(store, &profile_did, &[], profile, now)
                    .await?;
                if let Ok(mut names) = self.asked_from_public.lock() {
                    if names.len() >= MAX_PROFILE_TOTAL_REQUESTS {
                        names.pop_first();
                    }
                    names.insert(profile_did, name);
                }
                return Ok(());
            }
        }
        self.send_contact_request(store, advertisement_id, profile, now)
            .await
    }

    /// The names of people asked from `Public now` since this Home started.
    pub(crate) fn names_asked_from_public(&self) -> BTreeMap<String, String> {
        self.asked_from_public
            .lock()
            .map(|names| names.clone())
            .unwrap_or_default()
    }

    /// The request bound to one exact listing, for a Community node that does
    /// not carry requests by DID (see `request_listed_person`).
    pub(crate) async fn send_contact_request(
        &self,
        store: &CollaborationContactStore,
        advertisement_id: &str,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        if let Some(membership) = self.community_membership.as_ref() {
            membership.require_joined()?;
        }
        let profile_did = profile.document().profile_did.as_str();
        let read = store.read_only_snapshot()?;
        let advertisement = {
            let states = self.lock_client_states()?;
            states
                .get(profile_did)
                .and_then(|state| {
                    state
                        .visible_advertisements
                        .values()
                        .find(|advertisement| {
                            advertisement.verified.message().envelope_sha256() == advertisement_id
                        })
                        .cloned()
                })
                .ok_or_else(|| anyhow::anyhow!("discovery advertisement is not visible"))?
        };
        if read.is_blocked(advertisement.verified.profile_did()) {
            return Err(ProfileContactRequestRefusal::Blocked.into());
        }
        // A request bound to the listing would lie readably at the Community
        // node. The same request by ID goes as a letter.
        if crate::sealed::is_on(store.data_root()) {
            let listed = advertisement.verified.profile_did();
            return self
                .send_profile_contact_request(store, listed, &[], profile, now)
                .await
                .map(|_| ());
        }
        {
            let _guard = self
                .intent_mutex
                .lock()
                .map_err(|_| anyhow::anyhow!("discovery intent lock is poisoned"))?;
            let _community_choice = self
                .community_membership
                .as_ref()
                .map(|membership| membership.lock_joined())
                .transpose()?;
            match store.stored_outgoing_contact_request(
                advertisement.verified.message().envelope_sha256(),
                advertisement.verified.profile_did(),
                now,
            )? {
                Some(_) => {}
                None => {
                    let created_at = store
                        .read_only_snapshot()?
                        .new_request_time(advertisement.verified.profile_did(), now)?;
                    let request = self.authority.prepare_contact_request(
                        &advertisement.verified,
                        profile,
                        created_at,
                    )?;
                    store.record_outgoing_contact_request(
                        &request,
                        &advertisement.envelope_bytes,
                        now,
                    )?;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn submit_contact_decision(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        request_hash: &str,
        decision: CollaborationContactDecision,
        now: u64,
    ) -> anyhow::Result<()> {
        {
            let _guard = self
                .intent_mutex
                .lock()
                .map_err(|_| anyhow::anyhow!("discovery intent lock is poisoned"))?;
            let _community_choice = self
                .community_membership
                .as_ref()
                .map(|membership| membership.lock_joined())
                .transpose()?;
            let decided_at = |requester: &str| -> anyhow::Result<u64> {
                if decision == CollaborationContactDecision::Declined {
                    return Ok(now);
                }
                Ok(store
                    .read_only_snapshot()?
                    .acceptance_time(requester, now)?)
            };
            if store.is_profile_contact_request(request_hash)? {
                // A request addressed by DID: the decision carries this
                // Profile's current signed document, which the requester
                // checks against the DID it asked.
                match store.stored_profile_contact_decision(request_hash)? {
                    Some(stored) if stored != decision => {
                        anyhow::bail!("contact request already has a different terminal decision")
                    }
                    Some(_) => {}
                    None => {
                        let request = store
                            .pending_incoming_profile_request(request_hash, now)?
                            .ok_or_else(|| {
                                anyhow::anyhow!("contact request is not waiting for a decision")
                            })?;
                        let receipt = self.authority.prepare_profile_contact_decision_receipt(
                            &request,
                            profile,
                            decision,
                            decided_at(request.requester_profile_did())?,
                        )?;
                        store.record_profile_contact_decision(
                            &receipt,
                            &serde_json::to_vec(profile.signed_envelope())?,
                            now,
                        )?;
                    }
                }
                return Ok(());
            }
            match store.stored_contact_decision_receipt(request_hash)? {
                Some(receipt) => {
                    let stored_receipt: SignedCollaborationContactDecisionReceipt =
                        serde_json::from_slice(&receipt).map_err(|err| {
                            anyhow::anyhow!("stored contact decision receipt is invalid: {err}")
                        })?;
                    if stored_receipt.payload.decision != decision {
                        anyhow::bail!("contact request already has a different terminal decision");
                    }
                }
                None => store.decide_incoming_contact_request(request_hash, now, |request| {
                    self.authority.prepare_contact_decision_receipt(
                        request,
                        profile,
                        decision,
                        decided_at(request.requester_profile_did())?,
                    )
                })?,
            }
        }
        Ok(())
    }

    /// Removes an accepted contact. The revocation is minted and durably
    /// recorded in this call, so local removal is immediate; delivery to the
    /// peer's device rides the sync loop until acknowledged. Inbox stays the
    /// only Accept/Decline surface — removal is not a decision on a pending
    /// request, it ends an accepted relationship.
    pub(crate) async fn remove_contact(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        remote_profile_did: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        let _guard = self
            .intent_mutex
            .lock()
            .map_err(|_| anyhow::anyhow!("discovery intent lock is poisoned"))?;
        let read = store.read_only_snapshot()?;
        let snapshot = read.snapshot()?;
        // Behind a block the contact is still one, and would come back with its end.
        let contacts = snapshot.contacts().iter().chain(snapshot.withheld());
        let mut contacts = contacts.chain(snapshot.on_hold());
        let contact = contacts.find(|contact| contact.remote_profile_did() == remote_profile_did);
        let Some(contact) = contact else {
            let mut removed = snapshot.removed().iter();
            anyhow::ensure!(
                removed.any(|removed| removed.remote_profile_did() == remote_profile_did),
                "people contact not found"
            );
            return Ok(());
        };
        // The accepting Home's clock can be ahead. A removal of this
        // contact must cover its acceptance, even on a slower clock.
        let envelope = self.authority.prepare_contact_revocation_at(
            profile,
            remote_profile_did,
            contact.conversation_id(),
            read.next_contact_time(remote_profile_did, now)
                .max(contact.added_at()),
            now,
        )?;
        store.record_local_contact_revocation(&envelope, profile, now)?;
        #[cfg(unix)]
        self.direct_messages
            .contact_removed(store.local_profile_did(), remote_profile_did);
        Ok(())
    }

    /// Hands this Profile's acceptances straight to the Homes that asked,
    /// until each confirms. The Community node carries an answer only while
    /// its request lives; an asker who was away longer still gets it here.
    async fn hand_over_acceptances(&self, store: &CollaborationContactStore) -> anyhow::Result<()> {
        let acceptances = store
            .profile_contact_acceptances()?
            .into_iter()
            .map(|acceptance| (acceptance.request_hash.clone(), acceptance))
            .collect::<Vec<_>>();
        let live = acceptances
            .iter()
            .map(|(key, _)| key.clone())
            .collect::<HashSet<_>>();
        let outbox = || {
            self.acceptance_outbox
                .lock()
                .map_err(|_| anyhow::anyhow!("contact acceptance outbox lock is poisoned"))
        };
        let profile_did = store.local_profile_did();
        let due = outbox()?.due(
            profile_did,
            acceptances,
            &live,
            MAX_ACCEPTANCE_DELIVERIES_PER_SYNC,
        );
        let mut first_failure = Ok(());
        for (key, acceptance) in due {
            let delivered = self
                .direct_messages
                .deliver_contact_acceptance(&acceptance)
                .await;
            outbox()?.record_attempt(profile_did, &key, delivered.is_ok());
            first_failure = first_failure.and(delivered);
        }
        first_failure
    }

    async fn retry_contact_revocations(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        // A removal must eventually reach the removed peer, however long
        // they stay offline: end-of-life re-mints the exact signed fact.
        debug_assert!(matches!(
            DECLARED_CONTACT_REVOCATION_END_OF_LIFE,
            crate::collaboration_delivery::DeliveryEndOfLife::RemintExact
        ));
        let resendable = store.resendable_contact_revocations(MAX_DISCOVERY_QUERY_RESULTS)?;
        let mut plan = Vec::new();
        for pending in resendable {
            let envelope = if pending.expires_at <= now {
                // The peer stayed offline past one envelope lifetime. The
                // removal fact and its timestamp are unchanged; only the
                // delivery envelope is renewed, and the store checks that.
                let fresh = self.authority.prepare_contact_revocation_at(
                    profile,
                    &pending.remote_profile_did,
                    &crate::collaboration_contact_store::stable_direct_conversation_id(
                        &self.authority.profile.profile().network_id,
                        &profile.document().profile_did,
                        &pending.remote_profile_did,
                    )?,
                    pending.removed_at,
                    now,
                )?;
                store.refresh_local_contact_revocation(&pending.remote_profile_did, &fresh, now)?;
                fresh
            } else {
                pending.envelope
            };
            plan.push(crate::collaboration_delivery::DeliveryPlanItem {
                key: pending.remote_profile_did.clone(),
                envelope,
                recipient_endpoint_did: pending.recipient_endpoint_did.clone(),
            });
        }
        let direct = &self.direct_messages;
        crate::collaboration_delivery::run_bounded_delivery_pass(
            plan,
            |item| async move {
                let outcome = direct
                    .deliver_contact_revocation(&item.envelope, &item.recipient_endpoint_did, now)
                    .await
                    .map(|()| crate::collaboration_delivery::DeliveryAttempt::Settled);
                (item, outcome)
            },
            |item| store.settle_local_contact_revocation(&item.key, now),
        )
        .await
    }

    fn current_or_renewed_local_advertisement_if_enabled(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<Option<CachedAdvertisement>> {
        if !store.discovery_enabled()? {
            return Ok(None);
        }
        let profile_did = profile.document().profile_did.as_str();
        let maybe_current = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("discovery client state lock is poisoned"))?
            .get(profile_did)
            .and_then(|state| state.current_advertisement.clone());
        let maybe_current = match maybe_current {
            Some(current) => Some(current),
            None => self.stored_published_local_advertisement(store, now)?,
        };
        match maybe_current {
            Some(current)
                if same_signed_profile(&current.verified, profile)?
                    && current.verified.message().envelope().payload.expires_at
                        > now.saturating_add(DISCOVERY_ADVERTISEMENT_RENEWAL_WINDOW_SECS) =>
            {
                Ok(Some(current))
            }
            Some(_) => Ok(Some(
                self.prepare_and_store_local_advertisement(store, profile, now)?,
            )),
            None => Ok(Some(
                self.prepare_and_store_local_advertisement(store, profile, now)?,
            )),
        }
    }

    fn prepare_and_store_local_advertisement(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<CachedAdvertisement> {
        let envelope_bytes = self.authority.prepare_advertisement(profile, now)?;
        store.store_local_advertisement(&envelope_bytes, now)?;
        let verified = verify_collaboration_discovery_advertisement(
            &envelope_bytes,
            &self.authority.profile,
            now,
        )?;
        Ok(CachedAdvertisement {
            envelope_bytes,
            verified,
        })
    }

    fn stored_published_local_advertisement(
        &self,
        store: &CollaborationContactStore,
        now: u64,
    ) -> anyhow::Result<Option<CachedAdvertisement>> {
        self.cached_published_advertisement(store.published_local_advertisement(now)?, now)
    }
    fn cached_published_advertisement(
        &self,
        envelope_bytes: Option<Vec<u8>>,
        now: u64,
    ) -> anyhow::Result<Option<CachedAdvertisement>> {
        let Some(envelope_bytes) = envelope_bytes else {
            return Ok(None);
        };
        let verified = verify_collaboration_discovery_advertisement(
            &envelope_bytes,
            &self.authority.profile,
            now,
        )?;
        Ok(Some(CachedAdvertisement {
            envelope_bytes,
            verified,
        }))
    }

    fn require_profile_store_match<'a>(
        &self,
        store: &'a CollaborationContactStore,
        profile: &'a VerifiedCollaborationProfileDocument,
    ) -> anyhow::Result<&'a str> {
        let profile_did = profile.document().profile_did.as_str();
        if store.local_profile_did() != profile_did {
            anyhow::bail!("discovery profile does not match the scoped contact authority");
        }
        Ok(profile_did)
    }

    async fn resubmit_pending_outbox(
        &self,
        store: &CollaborationContactStore,
        now: u64,
    ) -> anyhow::Result<()> {
        let mut requests = VecDeque::from(
            store.resendable_outgoing_contact_requests(now, MAX_DISCOVERY_QUERY_RESULTS)?,
        );
        let mut decisions =
            VecDeque::from(store.resendable_contact_decisions(now, MAX_DISCOVERY_QUERY_RESULTS)?);
        let mut prefer_requests = true;
        // One refused item must not starve the rest of the outbox.
        let mut first_failure: Option<anyhow::Error> = None;
        for _ in 0..MAX_DISCOVERY_OUTBOX_SENDS_PER_SYNC {
            let next_is_request = match (requests.is_empty(), decisions.is_empty()) {
                (true, true) => break,
                (false, true) => true,
                (true, false) => false,
                (false, false) => prefer_requests,
            };
            if next_is_request {
                let request = requests
                    .pop_front()
                    .ok_or_else(|| anyhow::anyhow!("pending contact request queue underflow"))?;
                let sent = match self
                    .invoke_bootstrap(
                        "send_contact_request",
                        serde_json::to_value(DiscoveryProviderContactRequest {
                            op: "send_contact_request".to_string(),
                            request: encode_bytes(&request),
                        })?,
                    )
                    .await
                {
                    Ok(response) => {
                        require_discovery_provider_success(response, "contact request submission")
                    }
                    Err(err) => Err(err),
                };
                if let Err(err) = sent {
                    first_failure.get_or_insert(err);
                }
            } else {
                let receipt = decisions
                    .pop_front()
                    .ok_or_else(|| anyhow::anyhow!("pending contact decision queue underflow"))?;
                let sent = match self
                    .invoke_bootstrap(
                        "submit_contact_decision_receipt",
                        serde_json::to_value(DiscoveryProviderDecisionReceiptRequest {
                            op: "submit_contact_decision_receipt".to_string(),
                            receipt: encode_bytes(&receipt),
                        })?,
                    )
                    .await
                {
                    Ok(response) => {
                        require_discovery_provider_success(response, "contact decision submission")
                    }
                    Err(err) => Err(err),
                };
                if let Err(err) = sent {
                    first_failure.get_or_insert(err);
                }
            }
            if !requests.is_empty() && !decisions.is_empty() {
                prefer_requests = !prefer_requests;
            } else {
                prefer_requests = !requests.is_empty();
            }
        }
        match first_failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn set_transport_available(&self, profile_did: &str, available: bool) -> anyhow::Result<()> {
        let mut states = self.lock_client_states()?;
        let state = client_state_mut(&mut states, profile_did)?;
        state.transport_available = available;
        state.connecting = false;
        Ok(())
    }

    fn mark_query_unavailable(
        &self,
        profile_did: &str,
        current_advertisement: CachedAdvertisement,
    ) -> anyhow::Result<()> {
        let mut states = self.lock_client_states()?;
        let state = client_state_mut(&mut states, profile_did)?;
        state.current_advertisement = Some(current_advertisement);
        state.transport_available = false;
        state.connecting = false;
        Ok(())
    }

    fn mark_withdrawal_unavailable(
        &self,
        profile_did: &str,
        current_advertisement: &CachedAdvertisement,
    ) -> anyhow::Result<()> {
        let mut states = self.lock_client_states()?;
        let state = client_state_mut(&mut states, profile_did)?;
        state.remote_visibility_may_remain_until = Some(
            current_advertisement
                .verified
                .message()
                .envelope()
                .payload
                .expires_at,
        );
        state.transport_available = false;
        state.connecting = false;
        Ok(())
    }

    async fn poll_mailboxes(
        &self,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<()> {
        let request_poll = self.authority.prepare_mailbox_poll(
            profile,
            CollaborationDiscoveryMailboxKind::Requests,
            now,
        )?;
        let request_response = self
            .invoke_bootstrap(
                "poll_requests",
                serde_json::to_value(DiscoveryProviderMailboxPollRequest {
                    op: "poll_requests".to_string(),
                    poll: encode_bytes(&request_poll),
                })?,
            )
            .await?;
        let request_response: DiscoveryProviderMailboxResponse =
            serde_json::from_value(request_response)
                .context("invalid discovery request mailbox response")?;
        if request_response.status != "ok" {
            anyhow::bail!("discovery request mailbox returned an error");
        }
        // The node keeps a request for an hour, longer than the listing it
        // names. An entry that cannot be taken is left out, as in the mailbox
        // for requests by DID; the others and the answers still arrive.
        for request in request_response.data.requests {
            let recorded = decode_bytes(&request, "discovery request mailbox entry")
                .and_then(|bytes| store.record_incoming_contact_request(&bytes, now));
            if let Err(err) = recorded {
                tracing::info!(
                    error = %format!("{err:#}"),
                    "skipped a contact request from the Discovery mailbox"
                );
            }
        }

        let decision_poll = self.authority.prepare_mailbox_poll(
            profile,
            CollaborationDiscoveryMailboxKind::Decisions,
            now,
        )?;
        let decision_response = self
            .invoke_bootstrap(
                "poll_decisions",
                serde_json::to_value(DiscoveryProviderMailboxPollRequest {
                    op: "poll_decisions".to_string(),
                    poll: encode_bytes(&decision_poll),
                })?,
            )
            .await?;
        let decision_response: DiscoveryProviderMailboxResponse =
            serde_json::from_value(decision_response)
                .context("invalid discovery decision mailbox response")?;
        if decision_response.status != "ok" {
            anyhow::bail!("discovery decision mailbox returned an error");
        }
        for receipt in decision_response.data.decisions {
            let recorded = decode_bytes(&receipt, "discovery decision mailbox entry")
                .and_then(|bytes| store.record_contact_decision_receipt(&bytes, now));
            if let Err(err) = recorded {
                tracing::info!(
                    error = %format!("{err:#}"),
                    "skipped a decision from the Discovery mailbox"
                );
            }
        }
        Ok(())
    }

    fn status_from_state(
        &self,
        store: &CollaborationContactStore,
        now: u64,
    ) -> anyhow::Result<CollaborationDiscoveryStatus> {
        let enabled = store.discovery_enabled()? && self.community_joined();
        let stored_current = self.stored_published_local_advertisement(store, now)?;
        let mut states = self.lock_client_states()?;
        let state = client_state_mut(&mut states, store.local_profile_did())?;
        normalize_client_state_for_status(state, enabled, stored_current.as_ref(), now);
        let mut status =
            project_discovery_status(state, enabled, store.pending_incoming_requests(now)?)?;
        status.community_paused = !self.community_joined();
        if status.community_paused {
            status.available = false;
        }
        Ok(status)
    }

    async fn invoke_bootstrap(
        &self,
        op: &str,
        request: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let mut errors = Vec::new();
        for peer in self.bootstrap_peers.iter() {
            // `node_id` is a canonical raw Carrier endpoint id by contract
            // (validate_collaboration_bootstrap_peer); the provider route pins
            // peers by DID, so convert strictly and fail closed per peer.
            let peer_did = match peer
                .node_id
                .parse::<iroh::EndpointId>()
                .ok()
                .filter(|endpoint_id| endpoint_id.to_string() == peer.node_id)
                .map(|endpoint_id| crate::carrier::public_key_to_did(&endpoint_id))
            {
                Some(Ok(peer_did)) => peer_did,
                _ => {
                    errors.push(format!(
                        "bootstrap peer node_id '{}' is not a canonical Carrier endpoint id",
                        peer.node_id
                    ));
                    continue;
                }
            };
            if let Err(err) = self
                .registry
                .remember_carrier_peer_ticket(&peer_did, &peer.connect_ticket)
                .await
            {
                errors.push(err.to_string());
                continue;
            }
            match self
                .registry
                .invoke_provider(ProviderInvocation {
                    source: "collaboration-discovery".to_string(),
                    target: COLLABORATION_DISCOVERY_PROVIDER_SCHEME.to_string(),
                    op: op.to_string(),
                    request: {
                        let mut request = request.clone();
                        request["op"] = serde_json::Value::String(op.to_string());
                        request
                    },
                    transfer: ProviderTransfer::Json,
                    range: None,
                    progress: None,
                    transport: ProviderInvocationTransport::Carrier(
                        ProviderCarrierRoute::PeerDid {
                            peer_did,
                            timeout_ms: Some(DISCOVERY_PROVIDER_TIMEOUT_MS),
                            reply_wait_ms: Some(DISCOVERY_PROVIDER_TIMEOUT_MS),
                        },
                    ),
                })
                .await
            {
                Ok(mut response) => {
                    if let Some(object) = response.as_object_mut() {
                        object.remove("_runtime_transfer");
                    }
                    return Ok(response);
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
        anyhow::bail!("discovery relay invocation failed: {}", errors.join(" | "))
    }
}

fn sync_context_key(store: &CollaborationContactStore) -> DiscoverySyncContextKey {
    DiscoverySyncContextKey {
        principal_id: store.principal_id().to_string(),
        localhost_root: store.localhost_root().to_string(),
        profile_did: store.local_profile_did().to_string(),
    }
}

fn normalize_client_state_for_status(
    state: &mut DiscoveryClientState,
    enabled: bool,
    stored_current: Option<&CachedAdvertisement>,
    now: u64,
) {
    let stored_current = stored_current
        .filter(|current| current.verified.message().envelope().payload.expires_at > now);
    if state
        .current_advertisement
        .as_ref()
        .is_some_and(|current| current.verified.message().envelope().payload.expires_at <= now)
    {
        state.current_advertisement = None;
        state.visible_advertisements.clear();
    }
    if enabled {
        if state.current_advertisement.is_none() {
            state.current_advertisement = stored_current.cloned();
        }
    } else {
        state.current_advertisement = None;
        state.visible_advertisements.clear();
    }
    if !enabled && state.remote_visibility_may_remain_until.is_none() {
        state.remote_visibility_may_remain_until = stored_current.map(|advertisement| {
            advertisement
                .verified
                .message()
                .envelope()
                .payload
                .expires_at
        });
    }
    if state
        .remote_visibility_may_remain_until
        .is_some_and(|expires_at| expires_at <= now)
    {
        state.remote_visibility_may_remain_until = None;
    }
}

fn project_discovery_status(
    state: &DiscoveryClientState,
    enabled: bool,
    incoming_requests: Vec<PendingIncomingContactRequest>,
) -> anyhow::Result<CollaborationDiscoveryStatus> {
    let visible_people = if state.current_advertisement.is_some() {
        state
            .visible_advertisements
            .values()
            .map(|cached| DiscoveryVisiblePerson {
                advertisement_id: cached.verified.message().envelope_sha256().to_string(),
                profile_did: cached.verified.profile_did().to_string(),
                display_name: cached.verified.display_name().to_string(),
                handle: cached.verified.handle().map(str::to_string),
                last_seen_at: cached.verified.message().envelope().payload.created_at,
                expires_at: cached.verified.message().envelope().payload.expires_at,
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(CollaborationDiscoveryStatus {
        community_paused: false,
        available: state.transport_available,
        connecting: enabled && state.connecting,
        enabled,
        expires_at: state
            .current_advertisement
            .as_ref()
            .map(|current| current.verified.message().envelope().payload.expires_at),
        remote_visibility_may_remain_until: state.remote_visibility_may_remain_until,
        visible_people,
        incoming_requests,
    })
}

pub(crate) fn signed_profile_bytes(
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(profile.signed_envelope())?)
}

/// One Home root whose owner import replaced the in-memory Profile.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RecoveredProfileRoot {
    data_root: std::path::PathBuf,
    principal_id: String,
    localhost_root: String,
}

impl RecoveredProfileRoot {
    fn new(data_root: &Path, principal_id: &str, localhost_root: &str) -> Self {
        Self {
            data_root: data_root.to_path_buf(),
            principal_id: principal_id.to_string(),
            localhost_root: localhost_root.to_string(),
        }
    }

    fn from_store(store: &CollaborationContactStore) -> Self {
        Self::new(
            store.data_root(),
            store.principal_id(),
            store.localhost_root(),
        )
    }
}

pub(crate) fn mark_recovered_profile_root(
    recovered: &Mutex<BTreeSet<RecoveredProfileRoot>>,
    data_root: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<()> {
    recovered
        .lock()
        .map_err(|_| anyhow::anyhow!("recovered Profile root lock is poisoned"))?
        .insert(RecoveredProfileRoot::new(
            data_root,
            principal_id,
            localhost_root,
        ));
    Ok(())
}

/// After this process imports a root, registration cannot put a Profile ahead
/// of the restored head back into memory. Other roots keep the old rule.
pub(crate) fn ensure_recovered_profile_not_ahead_of_disk(
    recovered: &Mutex<BTreeSet<RecoveredProfileRoot>>,
    store: &CollaborationContactStore,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<()> {
    let restored = recovered
        .lock()
        .map_err(|_| anyhow::anyhow!("recovered Profile root lock is poisoned"))?
        .contains(&RecoveredProfileRoot::from_store(store));
    if restored {
        ensure_profile_not_ahead_of_disk(store, profile)?;
    }
    Ok(())
}

/// The Profile a caller wants to cache is not the head on disk.
pub(crate) fn ensure_profile_not_ahead_of_disk(
    store: &CollaborationContactStore,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<()> {
    if let Some(current) = crate::collaboration_profile_authority::load_profile_authority(
        store.data_root(),
        store.principal_id(),
        store.localhost_root(),
    )? {
        if current.document().profile_did != profile.document().profile_did
            || current.document().revision < profile.document().revision
            || (current.document().revision == profile.document().revision
                && signed_profile_bytes(&current)? != signed_profile_bytes(profile)?)
        {
            anyhow::bail!("Profile context no longer matches disk authority");
        }
    }
    Ok(())
}

/// Revalidates the existing Home-launch authority on each Runtime worker pass.
/// The sync context retains identifiers only; the session grant and proof
/// record remain the sole source of truth in the existing auth store.
struct ProfileContextAuthority<'a> {
    principal_id: &'a str,
    session_id: &'a str,
    proof_binding_id: Option<&'a str>,
    grant_id: &'a str,
    required_app: &'a str,
}

pub(crate) fn ensure_sync_context_authorized(
    store: &CollaborationContactStore,
    profile: &VerifiedCollaborationProfileDocument,
    principal_id: &str,
    session_id: &str,
    proof_binding_id: Option<&str>,
    grant_id: &str,
    now: u64,
) -> anyhow::Result<()> {
    ensure_profile_context_authorized(
        store,
        profile,
        ProfileContextAuthority {
            principal_id,
            session_id,
            proof_binding_id,
            grant_id,
            required_app: "home",
        },
        now,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_direct_context_authorized(
    store: &CollaborationContactStore,
    profile: &VerifiedCollaborationProfileDocument,
    principal_id: &str,
    session_id: &str,
    proof_binding_id: Option<&str>,
    grant_id: &str,
    authority_app: &str,
    now: u64,
) -> anyhow::Result<()> {
    // Session grants enumerate authority actors, and browser chat windows
    // act under Home authority — the caller passes the authority actor its
    // validated launch token already proved against the grant.
    ensure_profile_context_authorized(
        store,
        profile,
        ProfileContextAuthority {
            principal_id,
            session_id,
            proof_binding_id,
            grant_id,
            required_app: authority_app,
        },
        now,
    )
}

fn ensure_profile_context_authorized(
    store: &CollaborationContactStore,
    profile: &VerifiedCollaborationProfileDocument,
    authority: ProfileContextAuthority<'_>,
    now: u64,
) -> anyhow::Result<()> {
    if store.principal_id() != authority.principal_id {
        anyhow::bail!("Profile context principal does not match the scoped store");
    }
    if store.local_profile_did() != profile.document().profile_did {
        anyhow::bail!("Profile context Profile does not match the scoped store");
    }
    #[cfg(unix)]
    crate::person_move::ensure_here(store.data_root(), authority.principal_id)?;
    let proof_binding_id = authority
        .proof_binding_id
        .filter(|binding| !binding.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Profile context requires a proof-bound session"))?;
    let auth_data_dir = crate::api::gateway::home_launch_auth_data_dir(store.data_root());
    let grant = crate::auth::load_active_session_grant(&auth_data_dir, authority.session_id, now)
        .map_err(|_| anyhow::anyhow!("Profile context session is not active"))?;
    if grant.principal_id != authority.principal_id
        || grant.proof_binding_id != proof_binding_id
        || grant.grant_id != authority.grant_id
        || !grant.apps.iter().any(|app| app == authority.required_app)
    {
        anyhow::bail!("Profile context authority mismatch");
    }
    let principal =
        crate::auth::load_principal_for_proof_binding(&auth_data_dir, proof_binding_id)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    if principal.principal_id != authority.principal_id {
        anyhow::bail!("Profile context proof binding does not match the active principal");
    }
    let current_profile = crate::collaboration_profile_authority::load_profile_authority(
        store.data_root(),
        authority.principal_id,
        store.localhost_root(),
    )?
    .ok_or_else(|| anyhow::anyhow!("Profile context Profile is no longer available"))?;
    // Identity is the Profile DID, and it does not move when a person
    // renames themselves. Comparing whole signed documents asked whether the
    // Profile had changed at all, so editing your own name read as a
    // different authority and your Home stopped accepting your contacts'
    // mail. What actually threatens this context is a different Profile
    // taking over the store, or a rolled-back revision replaying an older
    // truth; a newer revision of the same DID is the same person, saying
    // something new about themselves.
    if current_profile.document().profile_did != profile.document().profile_did {
        anyhow::bail!("Profile context Profile no longer matches the registered authority");
    }
    if current_profile.document().revision < profile.document().revision {
        anyhow::bail!("Profile context Profile revision rolled back");
    }
    Ok(())
}

impl CollaborationDiscoveryStatus {
    pub(crate) fn community_paused(&self) -> bool {
        self.community_paused
    }

    pub(crate) fn available(&self) -> bool {
        self.available
    }

    /// Discovery is on and its first relay pass has not finished yet.
    pub(crate) fn connecting(&self) -> bool {
        self.connecting
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn expires_at(&self) -> Option<u64> {
        self.expires_at
    }

    #[cfg(test)]
    pub(crate) fn remote_visibility_may_remain(&self) -> bool {
        self.remote_visibility_may_remain_until.is_some()
    }

    pub(crate) fn remote_visibility_may_remain_until(&self) -> Option<u64> {
        self.remote_visibility_may_remain_until
    }

    pub(crate) fn visible_people(&self) -> &[DiscoveryVisiblePerson] {
        &self.visible_people
    }

    pub(crate) fn incoming_requests(&self) -> &[PendingIncomingContactRequest] {
        &self.incoming_requests
    }

    #[cfg(test)]
    pub(crate) fn with_connecting_for_test(mut self) -> Self {
        self.connecting = true;
        self
    }

    #[cfg(test)]
    pub(crate) fn test_new(
        available: bool,
        enabled: bool,
        expires_at: Option<u64>,
        remote_visibility_may_remain_until: Option<u64>,
        visible_people: Vec<DiscoveryVisiblePerson>,
        incoming_requests: Vec<PendingIncomingContactRequest>,
    ) -> Self {
        Self {
            community_paused: false,
            available,
            connecting: false,
            enabled,
            expires_at,
            remote_visibility_may_remain_until,
            visible_people,
            incoming_requests,
        }
    }
}

impl DiscoveryVisiblePerson {
    pub(crate) fn advertisement_id(&self) -> &str {
        &self.advertisement_id
    }

    pub(crate) fn profile_did(&self) -> &str {
        &self.profile_did
    }

    pub(crate) fn display_name(&self) -> &str {
        &self.display_name
    }

    pub(crate) fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    pub(crate) fn last_seen_at(&self) -> u64 {
        self.last_seen_at
    }

    #[cfg(test)]
    pub(crate) fn test_new(
        advertisement_id: impl Into<String>,
        display_name: impl Into<String>,
        handle: Option<String>,
        last_seen_at: u64,
        expires_at: u64,
    ) -> Self {
        let advertisement_id = advertisement_id.into();
        Self {
            profile_did: format!("did:key:test-{advertisement_id}"),
            advertisement_id,
            display_name: display_name.into(),
            handle,
            last_seen_at,
            expires_at,
        }
    }
}

impl CollaborationDiscoveryAuthority {
    fn new(
        signing_key: impl Into<DidSigner>,
        profile: VerifiedCollaborationNetworkProfile,
    ) -> Self {
        Self {
            signing_key: signing_key.into(),
            profile,
        }
    }

    fn prepare_advertisement(
        &self,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let payload = CollaborationDiscoveryAdvertisementPayload {
            signed_profile: profile.signed_envelope().clone(),
        };
        let envelope = self.sign_message(
            &profile.document().profile_did,
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Conversation,
                id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
            },
            COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
            canonical_payload_value(&payload)?,
            CollaborationMessageTiming {
                created_at: now,
                ttl_secs: COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
            },
        )?;
        verify_collaboration_discovery_advertisement(&envelope, &self.profile, now)?;
        Ok(envelope)
    }

    fn prepare_withdrawal(
        &self,
        current_advertisement: &VerifiedCollaborationDiscoveryAdvertisement,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let payload = CollaborationDiscoveryWithdrawalPayload {
            advertisement_envelope_sha256: current_advertisement
                .message()
                .envelope_sha256()
                .to_string(),
        };
        let envelope = self.sign_message(
            current_advertisement.profile_did(),
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Conversation,
                id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
            },
            COLLABORATION_DISCOVERY_WITHDRAWAL_PAYLOAD_TYPE,
            serde_json::to_value(payload)?,
            CollaborationMessageTiming {
                created_at: now,
                ttl_secs: COLLABORATION_DISCOVERY_CONTROL_TTL_SECS,
            },
        )?;
        verify_collaboration_discovery_withdrawal(
            &envelope,
            &self.profile,
            current_advertisement,
            now,
        )?;
        Ok(envelope)
    }

    fn prepare_mailbox_poll(
        &self,
        profile: &VerifiedCollaborationProfileDocument,
        mailbox_kind: CollaborationDiscoveryMailboxKind,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let local_endpoint_did = self.local_device_did();
        if !profile.authorizes_endpoint(&local_endpoint_did) {
            anyhow::bail!("local endpoint is not authorized by the signed Profile");
        }
        let envelope = self.sign_message(
            &profile.document().profile_did,
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: profile.document().profile_did.clone(),
            },
            COLLABORATION_DISCOVERY_MAILBOX_POLL_PAYLOAD_TYPE,
            serde_json::to_value(CollaborationDiscoveryMailboxPollPayload {
                mailbox_kind,
                profile_did: profile.document().profile_did.clone(),
            })?,
            CollaborationMessageTiming {
                created_at: now,
                ttl_secs: COLLABORATION_DISCOVERY_CONTROL_TTL_SECS,
            },
        )?;
        verify_collaboration_discovery_mailbox_poll(&envelope, &self.profile, now)?;
        Ok(envelope)
    }

    fn prepare_contact_request(
        &self,
        advertisement: &VerifiedCollaborationDiscoveryAdvertisement,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let payload = CollaborationContactRequestPayload {
            advertisement_envelope_sha256: advertisement.message().envelope_sha256().to_string(),
            signed_profile: profile.signed_envelope().clone(),
        };
        let envelope = self.sign_message(
            &profile.document().profile_did,
            COLLABORATION_DISCOVERY_CONTACT_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: advertisement
                    .message()
                    .envelope()
                    .payload
                    .sender_profile_did
                    .clone(),
            },
            COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
            canonical_payload_value(&payload)?,
            CollaborationMessageTiming {
                created_at: now,
                ttl_secs: COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS,
            },
        )?;
        verify_collaboration_contact_request(&envelope, &self.profile, advertisement, now)?;
        Ok(envelope)
    }

    fn prepare_contact_decision_receipt(
        &self,
        request: &VerifiedCollaborationContactRequest,
        profile: &VerifiedCollaborationProfileDocument,
        decision: CollaborationContactDecision,
        decided_at: u64,
    ) -> anyhow::Result<Vec<u8>> {
        self.sign_contact_decision_receipt(
            request.message(),
            request.profile(),
            profile,
            decision,
            decided_at,
        )
    }

    /// A request addressed to `recipient_profile_did`, carrying this
    /// Profile's signed document. It is only queued; the outbox sends it.
    fn prepare_profile_contact_request(
        &self,
        recipient_profile_did: &str,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        if !profile.authorizes_endpoint(&self.local_device_did()) {
            anyhow::bail!("local endpoint is not authorized by the signed Profile");
        }
        let envelope = self.sign_message(
            &profile.document().profile_did,
            COLLABORATION_PROFILE_CONTACT_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: recipient_profile_did.to_string(),
            },
            COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
            canonical_payload_value(&CollaborationProfileContactRequestPayload {
                signed_profile: profile.signed_envelope().clone(),
            })?,
            CollaborationMessageTiming {
                created_at: now,
                ttl_secs: COLLABORATION_PROFILE_CONTACT_REQUEST_TTL_SECS,
            },
        )?;
        verify_collaboration_profile_contact_request(&envelope, &self.profile, now)?;
        Ok(envelope)
    }

    /// A poll of this Profile's mailbox for requests by DID or answers to
    /// them. It carries the signed Profile, so the relay needs no listing.
    fn prepare_profile_mailbox_poll(
        &self,
        profile: &VerifiedCollaborationProfileDocument,
        mailbox_kind: CollaborationDiscoveryMailboxKind,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        if !profile.authorizes_endpoint(&self.local_device_did()) {
            anyhow::bail!("local endpoint is not authorized by the signed Profile");
        }
        let envelope = self.sign_message(
            &profile.document().profile_did,
            COLLABORATION_PROFILE_CONTACT_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: profile.document().profile_did.clone(),
            },
            COLLABORATION_DISCOVERY_MAILBOX_POLL_PAYLOAD_TYPE,
            canonical_payload_value(&CollaborationProfileMailboxPollPayload {
                mailbox_kind,
                signed_profile: profile.signed_envelope().clone(),
            })?,
            CollaborationMessageTiming {
                created_at: now,
                ttl_secs: COLLABORATION_DISCOVERY_CONTROL_TTL_SECS,
            },
        )?;
        verify_collaboration_profile_mailbox_poll(&envelope, &self.profile, now)?;
        Ok(envelope)
    }

    fn prepare_profile_contact_decision_receipt(
        &self,
        request: &VerifiedCollaborationProfileContactRequest,
        profile: &VerifiedCollaborationProfileDocument,
        decision: CollaborationContactDecision,
        decided_at: u64,
    ) -> anyhow::Result<Vec<u8>> {
        self.sign_contact_decision_receipt(
            request.message(),
            request.profile(),
            profile,
            decision,
            decided_at,
        )
    }

    fn sign_contact_decision_receipt(
        &self,
        request_message: &crate::collaboration_protocol::VerifiedCollaborationMessage,
        requester_profile: &VerifiedCollaborationProfileDocument,
        profile: &VerifiedCollaborationProfileDocument,
        decision: CollaborationContactDecision,
        decided_at: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let request_payload = &request_message.envelope().payload;
        if request_payload.recipient.id != profile.document().profile_did {
            anyhow::bail!("contact decision recipient does not match this Profile");
        }
        let local_endpoint_did = self.local_device_did();
        if !profile.authorizes_endpoint(&local_endpoint_did) {
            anyhow::bail!("contact decision Profile does not authorize this Runtime endpoint");
        }
        let payload = CollaborationContactDecisionReceipt {
            schema: COLLABORATION_CONTACT_DECISION_RECEIPT_SCHEMA_V1.to_string(),
            network_id: request_payload.network_id.clone(),
            request_envelope_sha256: request_message.envelope_sha256().to_string(),
            conversation_id: request_payload.conversation_id.clone(),
            requester_profile_did: requester_profile.document().profile_did.clone(),
            requester_endpoint_did: requester_profile.sole_endpoint_did()?.to_string(),
            request_message_id: request_payload.message_id.clone(),
            request_message_nonce: request_payload.nonce.clone(),
            recipient_profile_did: profile.document().profile_did.clone(),
            recipient_endpoint_did: local_endpoint_did,
            decision,
            decided_at,
        };
        let payload_bytes = serde_json::to_vec(&serde_json::to_value(&payload)?)?;
        let (signature, signer_did) = sign_in_domain(
            &self.signing_key.for_person(&payload.recipient_profile_did),
            COLLABORATION_CONTACT_DECISION_RECEIPT_SIGNATURE_DOMAIN_V1,
            &payload_bytes,
        )?;
        Ok(
            canonical_signed_collaboration_contact_decision_receipt_bytes(
                &SignedCollaborationContactDecisionReceipt {
                    payload,
                    signature,
                    signer_did,
                },
            )?,
        )
    }

    fn prepare_contact_revocation_at(
        &self,
        profile: &VerifiedCollaborationProfileDocument,
        remote_profile_did: &str,
        conversation_id: &str,
        removed_at: u64,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        if !profile.authorizes_endpoint(&self.local_device_did()) {
            anyhow::bail!("contact revocation Profile does not authorize this Runtime endpoint");
        }
        let payload = crate::collaboration_discovery::CollaborationContactRevocationPayload {
            revoking_profile_did: profile.document().profile_did.clone(),
            revoked_profile_did: remote_profile_did.to_string(),
            end_verb: crate::collaboration_discovery::COLLABORATION_CONTACT_END_VERB_REMOVE
                .to_string(),
            removed_at,
        };
        let envelope = self.sign_message(
            &profile.document().profile_did,
            conversation_id,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: remote_profile_did.to_string(),
            },
            crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_PAYLOAD_TYPE,
            canonical_payload_value(&payload)?,
            CollaborationMessageTiming {
                created_at: now,
                ttl_secs: crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_TTL_SECS,
            },
        )?;
        crate::collaboration_discovery::verify_collaboration_contact_revocation(
            &envelope,
            &self.profile,
            now,
        )?;
        Ok(envelope)
    }

    fn sign_message(
        &self,
        sender_profile_did: &str,
        conversation_id: &str,
        recipient: CollaborationRecipient,
        payload_type: &str,
        payload: serde_json::Value,
        timing: CollaborationMessageTiming,
    ) -> anyhow::Result<Vec<u8>> {
        validate_id(conversation_id, "collaboration discovery conversation_id")?;
        let expires_at = timing
            .created_at
            .checked_add(timing.ttl_secs)
            .context("collaboration discovery TTL overflows its timestamp")?;
        let message = CollaborationMessage {
            schema: COLLABORATION_MESSAGE_SCHEMA_V1.to_string(),
            network_id: self.profile.profile().network_id.clone(),
            conversation_id: conversation_id.to_string(),
            message_id: random_hex_128()?,
            nonce: random_hex_128()?,
            created_at: timing.created_at,
            expires_at,
            sender_profile_did: sender_profile_did.to_string(),
            sender_service: COLLABORATION_DISCOVERY_SERVICE.to_string(),
            recipient,
            payload_type: payload_type.to_string(),
            payload,
        };
        let payload_bytes = canonical_collaboration_message_bytes(&message)?;
        let (signature, signer_did) = sign_in_domain(
            &self.signing_key.for_person(sender_profile_did),
            COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
            &payload_bytes,
        )?;
        Ok(canonical_signed_collaboration_message_bytes(
            &SignedCollaborationMessage {
                payload: message,
                signature,
                signer_did,
            },
        )?)
    }

    fn local_device_did(&self) -> String {
        self.signing_key.did().to_string()
    }
}

mod relay;
#[cfg(unix)]
#[cfg(test)]
use relay::*;

fn decode_advertisement_response(
    profile: &VerifiedCollaborationNetworkProfile,
    response: &DiscoveryProviderAdvertisementResponse,
    now: u64,
) -> anyhow::Result<Vec<CachedAdvertisement>> {
    if response.data.advertisements.len() > MAX_DISCOVERY_QUERY_RESULTS {
        anyhow::bail!("discovery query returned too many advertisements");
    }
    let mut seen = HashSet::new();
    let mut advertisements_by_profile = HashMap::new();
    for entry in &response.data.advertisements {
        let envelope_bytes = decode_bytes(entry, "discovery advertisement response entry")?;
        let verified = verify_collaboration_discovery_advertisement(&envelope_bytes, profile, now)?;
        let advertisement_id = verified.message().envelope_sha256().to_string();
        if !seen.insert(advertisement_id) {
            continue;
        }
        merge_profile_scoped_advertisement(
            &mut advertisements_by_profile,
            CachedAdvertisement {
                envelope_bytes,
                verified,
            },
        )?;
    }
    let mut advertisements = advertisements_by_profile.into_values().collect::<Vec<_>>();
    advertisements.sort_by(compare_cached_advertisements);
    advertisements.reverse();
    Ok(advertisements)
}

fn same_signed_profile(
    advertisement: &VerifiedCollaborationDiscoveryAdvertisement,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<bool> {
    Ok(serde_json::to_vec(advertisement.signed_profile())?
        == serde_json::to_vec(profile.signed_envelope())?)
}

fn compare_cached_advertisements(
    left: &CachedAdvertisement,
    right: &CachedAdvertisement,
) -> std::cmp::Ordering {
    left.verified
        .message()
        .envelope()
        .payload
        .created_at
        .cmp(&right.verified.message().envelope().payload.created_at)
        .then(
            left.verified
                .message()
                .envelope_sha256()
                .cmp(right.verified.message().envelope_sha256()),
        )
}

fn merge_profile_scoped_advertisement(
    advertisements_by_profile: &mut HashMap<String, CachedAdvertisement>,
    advertisement: CachedAdvertisement,
) -> anyhow::Result<()> {
    let profile_did = advertisement.verified.profile_did().to_string();
    let merged = match advertisements_by_profile.get(&profile_did) {
        Some(existing) => merge_two_profile_scoped_advertisements(existing, advertisement)?,
        None => advertisement,
    };
    advertisements_by_profile.insert(profile_did, merged);
    Ok(())
}

fn merge_two_profile_scoped_advertisements(
    existing: &CachedAdvertisement,
    incoming: CachedAdvertisement,
) -> anyhow::Result<CachedAdvertisement> {
    match incoming
        .verified
        .profile_revision()
        .cmp(&existing.verified.profile_revision())
    {
        std::cmp::Ordering::Greater => Ok(incoming),
        std::cmp::Ordering::Less => Ok(existing.clone()),
        std::cmp::Ordering::Equal => {
            if incoming.verified.profile_envelope_sha256()?
                != existing.verified.profile_envelope_sha256()?
            {
                anyhow::bail!("conflicting discovery profile revision for the same profile DID");
            }
            if compare_cached_advertisements(&incoming, existing).is_gt() {
                Ok(incoming)
            } else {
                Ok(existing.clone())
            }
        }
    }
}

fn advertisement_allowed_by_profile_heads(
    heads: &BTreeMap<String, ObservedProfileHead>,
    advertisement: &CachedAdvertisement,
) -> anyhow::Result<bool> {
    let Some(head) = heads.get(advertisement.verified.profile_did()) else {
        return Ok(true);
    };
    match advertisement
        .verified
        .profile_revision()
        .cmp(&head.revision)
    {
        std::cmp::Ordering::Greater => Ok(true),
        std::cmp::Ordering::Less => Ok(false),
        std::cmp::Ordering::Equal => {
            if advertisement.verified.profile_envelope_sha256()? != head.profile_envelope_sha256 {
                anyhow::bail!("conflicting discovery profile revision for the same profile DID");
            }
            Ok(true)
        }
    }
}

/// The listing names a revision this Home saw before with other content.
fn contradicts_profile_head(
    heads: &BTreeMap<String, ObservedProfileHead>,
    advertisement: &CachedAdvertisement,
) -> anyhow::Result<bool> {
    let Some(head) = heads.get(advertisement.verified.profile_did()) else {
        return Ok(false);
    };
    Ok(advertisement.verified.profile_revision() == head.revision
        && advertisement.verified.profile_envelope_sha256()? != head.profile_envelope_sha256)
}

fn remember_profile_head(
    heads: &mut BTreeMap<String, ObservedProfileHead>,
    advertisement: &CachedAdvertisement,
) -> anyhow::Result<()> {
    let profile_did = advertisement.verified.profile_did().to_string();
    let observed_at = advertisement
        .verified
        .message()
        .envelope()
        .payload
        .created_at;
    let incoming = ObservedProfileHead {
        revision: advertisement.verified.profile_revision(),
        profile_envelope_sha256: advertisement.verified.profile_envelope_sha256()?,
        observed_at,
    };
    match heads.get(&profile_did) {
        None => {
            heads.insert(profile_did, incoming);
        }
        Some(existing) => match incoming.revision.cmp(&existing.revision) {
            std::cmp::Ordering::Greater => {
                heads.insert(profile_did, incoming);
            }
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Equal => {
                if incoming.profile_envelope_sha256 != existing.profile_envelope_sha256 {
                    anyhow::bail!(
                        "conflicting discovery profile revision for the same profile DID"
                    );
                }
                if incoming.observed_at >= existing.observed_at {
                    heads.insert(profile_did, incoming);
                }
            }
        },
    }
    Ok(())
}

fn prune_observed_profile_heads(heads: &mut BTreeMap<String, ObservedProfileHead>) {
    while heads.len() > MAX_DISCOVERY_QUERY_RESULTS {
        let Some(evict_profile_did) = heads
            .iter()
            .min_by(|left, right| {
                left.1
                    .observed_at
                    .cmp(&right.1.observed_at)
                    .then(left.0.cmp(right.0))
            })
            .map(|(profile_did, _)| profile_did.clone())
        else {
            break;
        };
        heads.remove(&evict_profile_did);
    }
}

fn client_state_mut<'a>(
    states: &'a mut BTreeMap<String, DiscoveryClientState>,
    profile_did: &str,
) -> anyhow::Result<&'a mut DiscoveryClientState> {
    if !states.contains_key(profile_did) && states.len() >= MAX_DISCOVERY_CLIENT_STATES {
        if let Some(disposable_profile_did) = states.iter().find_map(|(candidate, state)| {
            (state.current_advertisement.is_none()
                && state.visible_advertisements.is_empty()
                && state.observed_profile_heads.is_empty()
                && state.remote_visibility_may_remain_until.is_none()
                && state.transport_available
                && !state.connecting)
                .then(|| candidate.clone())
        }) {
            states.remove(&disposable_profile_did);
        } else {
            anyhow::bail!("discovery client state capacity is full");
        }
    }
    Ok(states.entry(profile_did.to_string()).or_default())
}

fn apply_decoded_advertisements(
    state: &mut DiscoveryClientState,
    advertisements: Vec<CachedAdvertisement>,
    transport_available: bool,
) -> anyhow::Result<()> {
    let mut candidate_heads = state.observed_profile_heads.clone();
    let mut candidate_visible = BTreeMap::new();
    for advertisement in advertisements {
        // A Profile restored from a Recovery Kit can carry a revision number
        // this Home already saw with other content. That person is left out
        // until their next update; everybody else in the answer is shown.
        if contradicts_profile_head(&state.observed_profile_heads, &advertisement)? {
            continue;
        }
        if !advertisement_allowed_by_profile_heads(&candidate_heads, &advertisement)? {
            continue;
        }
        remember_profile_head(&mut candidate_heads, &advertisement)?;
        candidate_visible.insert(
            advertisement.verified.profile_did().to_string(),
            advertisement,
        );
    }
    prune_observed_profile_heads(&mut candidate_heads);
    state.observed_profile_heads = candidate_heads;
    state.visible_advertisements = candidate_visible;
    state.transport_available = transport_available;
    state.connecting = false;
    Ok(())
}

fn advertisement_hash_from_contact_request(envelope_bytes: &[u8]) -> anyhow::Result<String> {
    let envelope: SignedCollaborationMessage =
        serde_json::from_slice(envelope_bytes).context("invalid contact request envelope")?;
    let payload: CollaborationContactRequestPayload =
        serde_json::from_value(envelope.payload.payload)
            .context("invalid contact request payload")?;
    Ok(payload.advertisement_envelope_sha256)
}

fn advertisement_hash_from_discovery_withdrawal(envelope_bytes: &[u8]) -> anyhow::Result<String> {
    let envelope: SignedCollaborationMessage =
        serde_json::from_slice(envelope_bytes).context("invalid discovery withdrawal envelope")?;
    let payload: CollaborationDiscoveryWithdrawalPayload =
        serde_json::from_value(envelope.payload.payload)
            .context("invalid discovery withdrawal payload")?;
    Ok(payload.advertisement_envelope_sha256)
}

fn sender_profile_did_from_message(envelope_bytes: &[u8]) -> anyhow::Result<String> {
    let envelope: SignedCollaborationMessage =
        serde_json::from_slice(envelope_bytes).context("invalid collaboration message envelope")?;
    Ok(envelope.payload.sender_profile_did)
}

/// Who wrote a signed message and whom it is addressed to. Its signature is
/// checked where it is recorded.
fn addressed_to(
    envelope: &[u8],
) -> anyhow::Result<elastos_common::collaboration_protocol::CollaborationMessage> {
    let message: elastos_common::collaboration_protocol::SignedCollaborationMessage =
        serde_json::from_slice(envelope).context("invalid contact message")?;
    Ok(message.payload)
}

fn encode_bytes(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn canonical_payload_value<T: Serialize>(payload: &T) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::from_slice(&serde_json::to_vec(payload)?)?)
}

fn decode_bytes(value: &str, label: &str) -> anyhow::Result<Vec<u8>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value)
        .with_context(|| format!("invalid {label} base64"))?;
    if encode_bytes(&bytes) != value {
        anyhow::bail!("{label} base64 is not canonical");
    }
    Ok(bytes)
}

fn current_timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn due_sync_contexts(
    contexts: &SyncContexts,
    now: u64,
) -> Vec<(DiscoverySyncContextKey, DiscoverySyncContext)> {
    select_due_sync_keys(
        contexts.iter().map(|(key, context)| {
            (
                key.clone(),
                context
                    .discovery_next_wake_at
                    .min(context.direct_next_wake_at)
                    .min(context.profile_next_wake_at),
            )
        }),
        now,
    )
    .into_iter()
    .filter_map(|key| contexts.get(&key).cloned().map(|context| (key, context)))
    .collect()
}

/// The next try is a time of day, at most the longest pause away when it is noted. One that is
/// further away was noted before the clock was put back: it is due now.
pub(crate) fn sync_wake_at(next_wake_at: u64, now: u64) -> u64 {
    if next_wake_at.saturating_sub(now) > 2 * DISCOVERY_SYNC_MAX_BACKOFF_SECS {
        now
    } else {
        next_wake_at
    }
}

pub(crate) fn update_sync_schedule(
    next_wake_at: &mut u64,
    failures: &mut u8,
    success: bool,
    success_cadence: u64,
    now: u64,
) {
    if success {
        *failures = 0;
        *next_wake_at = now.saturating_add(success_cadence);
        return;
    }
    *failures = failures.saturating_add(1).min(6);
    let exponent = u32::from(failures.saturating_sub(1));
    let delay = DISCOVERY_SYNC_BASE_BACKOFF_SECS
        .saturating_mul(1_u64 << exponent)
        .min(DISCOVERY_SYNC_MAX_BACKOFF_SECS);
    *next_wake_at = now.saturating_add(delay);
}

fn select_due_sync_keys<K>(entries: impl Iterator<Item = (K, u64)>, now: u64) -> Vec<K>
where
    K: Ord,
{
    entries
        .filter(|(_, next_wake_at)| *next_wake_at <= now)
        .min_by(|(left_key, left_wake_at), (right_key, right_wake_at)| {
            left_wake_at
                .cmp(right_wake_at)
                .then_with(|| left_key.cmp(right_key))
        })
        .map(|(key, _)| key)
        .into_iter()
        .take(MAX_DISCOVERY_SYNC_WORK_PER_WAKE)
        .collect()
}

fn require_discovery_provider_success(
    response: serde_json::Value,
    operation: &str,
) -> anyhow::Result<()> {
    match serde_json::from_value(response) {
        Ok(DiscoveryProviderStatusResponse { status, .. }) if status == "ok" => Ok(()),
        _ => anyhow::bail!("{operation} failed"),
    }
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use async_trait::async_trait;
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use crate::crypto::domain_separated_sign;
    use elastos_common::collaboration_protocol::collaboration_message_envelope_sha256;
    use elastos_runtime::signature::generate_keypair;
    use sha2::Digest;
    use tokio::time::sleep;

    use crate::carrier::{start_carrier_node_with_registry, CarrierGossipProvider};
    use crate::collaboration_contact_store::{
        CollaborationContactRelationship, CollaborationContactStoreSnapshot,
    };
    use crate::collaboration_network::{
        canonical_collaboration_network_profile_payload_bytes,
        validate_collaboration_network_profile, CollaborationBootstrapPeer,
        CollaborationNetworkProfile, CollaborationNetworkProfileMode,
        SignedCollaborationNetworkProfile, COLLABORATION_NETWORK_PROFILE_SCHEMA,
        COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
    };
    use crate::collaboration_profile_authority::{
        signed_profile_document_for_test, VerifiedCollaborationProfileDocument,
    };

    const NETWORK: &str = "elastos.community.test";
    /// A fresh authenticated Carrier source endpoint, as the provider plane
    /// stamps it on a remote call.
    fn test_relay_source() -> String {
        crate::crypto::encode_signing_key_did(&SigningKey::from_bytes(
            &generate_keypair().0.to_bytes(),
        ))
    }

    fn from_source(mut request: serde_json::Value, source_endpoint_did: &str) -> serde_json::Value {
        request["_runtime_invocation"] =
            serde_json::json!({ "carrier": { "source_endpoint_did": source_endpoint_did } });
        request
    }

    /// A relay call from the device that signed the listing or request, as a
    /// Home sends it over its own Carrier endpoint.
    fn from_signer(request: serde_json::Value) -> serde_json::Value {
        let envelope = ["advertisement", "request"]
            .into_iter()
            .find_map(|field| request[field].as_str())
            .expect("relay test call carries a signed envelope");
        let envelope = decode_bytes(envelope, "relay test envelope").unwrap();
        let signer_did = serde_json::from_slice::<
            elastos_common::collaboration_protocol::SignedCollaborationMessage,
        >(&envelope)
        .unwrap()
        .signer_did;
        from_source(request, &signer_did)
    }

    const TEST_MAX_REQUESTS_PER_SENDER: usize = 14;
    const TEST_MAX_DECISIONS_PER_SENDER: usize = 16;

    struct ControllableRelayProvider {
        inner: CollaborationDiscoveryRelayProvider,
        reject_request_submissions: AtomicBool,
        reject_decision_submissions: AtomicBool,
        reject_withdrawals: AtomicBool,
        reject_mailboxes: AtomicBool,
        withdrawal_response: Mutex<Option<serde_json::Value>>,
        request_submission_response: Mutex<Option<serde_json::Value>>,
        submission_log: Mutex<Vec<LoggedRelayOperation>>,
    }

    #[derive(Default)]
    struct CountingDiscoveryProvider {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl Provider for CountingDiscoveryProvider {
        fn schemes(&self) -> Vec<&'static str> {
            vec![COLLABORATION_DISCOVERY_PROVIDER_SCHEME]
        }

        fn name(&self) -> &'static str {
            "counting-collaboration-discovery"
        }

        async fn handle(
            &self,
            _request: elastos_runtime::provider::ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "counting provider has no resource routes".to_string(),
            ))
        }

        async fn send_raw(
            &self,
            _request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(serde_json::json!({ "status": "ok" }))
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum LoggedRelayOperation {
        Request(String),
        Decision(String),
    }

    impl ControllableRelayProvider {
        fn new(profile: VerifiedCollaborationNetworkProfile) -> Self {
            Self {
                inner: CollaborationDiscoveryRelayProvider::new(profile),
                reject_request_submissions: AtomicBool::new(false),
                reject_decision_submissions: AtomicBool::new(false),
                reject_withdrawals: AtomicBool::new(false),
                reject_mailboxes: AtomicBool::new(false),
                withdrawal_response: Mutex::new(None),
                request_submission_response: Mutex::new(None),
                submission_log: Mutex::new(Vec::new()),
            }
        }

        fn reject_requests(&self) {
            self.reject_request_submissions
                .store(true, Ordering::SeqCst);
        }

        fn allow_requests(&self) {
            self.reject_request_submissions
                .store(false, Ordering::SeqCst);
        }

        fn reject_decisions(&self) {
            self.reject_decision_submissions
                .store(true, Ordering::SeqCst);
        }

        fn allow_decisions(&self) {
            self.reject_decision_submissions
                .store(false, Ordering::SeqCst);
        }

        fn reject_withdrawals(&self) {
            self.reject_withdrawals.store(true, Ordering::SeqCst);
        }

        fn allow_withdrawals(&self) {
            self.reject_withdrawals.store(false, Ordering::SeqCst);
        }

        fn set_withdrawal_response(&self, response: serde_json::Value) {
            *self.withdrawal_response.lock().unwrap() = Some(response);
        }

        fn set_request_submission_response(&self, response: serde_json::Value) {
            *self.request_submission_response.lock().unwrap() = Some(response);
        }

        fn clear_request_submission_response(&self) {
            *self.request_submission_response.lock().unwrap() = None;
        }

        fn reject_mailboxes(&self) {
            self.reject_mailboxes.store(true, Ordering::SeqCst);
        }

        fn submission_log(&self) -> Vec<LoggedRelayOperation> {
            self.submission_log.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Provider for ControllableRelayProvider {
        async fn handle(
            &self,
            request: elastos_runtime::provider::ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            self.inner.handle(request).await
        }

        fn schemes(&self) -> Vec<&'static str> {
            self.inner.schemes()
        }

        fn name(&self) -> &'static str {
            self.inner.name()
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            let op = request.get("op").and_then(|value| value.as_str());
            match op {
                Some("send_contact_request")
                    if self.reject_request_submissions.load(Ordering::SeqCst) =>
                {
                    return Err(ProviderError::Provider(
                        "discovery request submission is temporarily unavailable".to_string(),
                    ));
                }
                Some("submit_contact_decision_receipt")
                    if self.reject_decision_submissions.load(Ordering::SeqCst) =>
                {
                    return Err(ProviderError::Provider(
                        "discovery decision submission is temporarily unavailable".to_string(),
                    ));
                }
                Some("withdraw") if self.reject_withdrawals.load(Ordering::SeqCst) => {
                    return Err(ProviderError::Provider(
                        "discovery withdrawal is temporarily unavailable".to_string(),
                    ));
                }
                Some("withdraw") => {
                    if let Some(response) = self.withdrawal_response.lock().unwrap().clone() {
                        return Ok(response);
                    }
                }
                Some("send_contact_request") => {
                    if let Some(response) = self.request_submission_response.lock().unwrap().clone()
                    {
                        return Ok(response);
                    }
                }
                Some("poll_requests" | "poll_decisions")
                    if self.reject_mailboxes.load(Ordering::SeqCst) =>
                {
                    return Err(ProviderError::Provider(
                        "discovery mailbox polling is temporarily unavailable".to_string(),
                    ));
                }
                _ => {}
            }
            let response = self.inner.send_raw(request).await?;
            match op {
                Some("send_contact_request") => {
                    let envelope = request
                        .get("request")
                        .and_then(|value| value.as_str())
                        .ok_or_else(|| {
                            ProviderError::Provider(
                                "missing request bytes in contact request submission".to_string(),
                            )
                        })?;
                    let bytes = decode_bytes(envelope, "logged contact request")
                        .map_err(|err| ProviderError::Provider(err.to_string()))?;
                    let request_hash = collaboration_message_envelope_sha256(&bytes);
                    self.submission_log
                        .lock()
                        .unwrap()
                        .push(LoggedRelayOperation::Request(request_hash));
                }
                Some("submit_contact_decision_receipt") => {
                    let envelope = request
                        .get("receipt")
                        .and_then(|value| value.as_str())
                        .ok_or_else(|| {
                            ProviderError::Provider(
                                "missing receipt bytes in contact decision submission".to_string(),
                            )
                        })?;
                    let bytes = decode_bytes(envelope, "logged contact decision receipt")
                        .map_err(|err| ProviderError::Provider(err.to_string()))?;
                    let receipt: SignedCollaborationContactDecisionReceipt =
                        serde_json::from_slice(&bytes).map_err(|err| {
                            ProviderError::Provider(format!(
                                "invalid contact decision receipt envelope: {err}"
                            ))
                        })?;
                    self.submission_log
                        .lock()
                        .unwrap()
                        .push(LoggedRelayOperation::Decision(
                            receipt.payload.request_envelope_sha256,
                        ));
                }
                _ => {}
            }
            Ok(response)
        }
    }

    pub(crate) fn signed_profile(
        network_id: &str,
        trusted_signing_key: &SigningKey,
        bootstrap_peers: Vec<CollaborationBootstrapPeer>,
    ) -> VerifiedCollaborationNetworkProfile {
        let signer_did = crate::crypto::encode_signing_key_did(trusted_signing_key);
        let profile = CollaborationNetworkProfile {
            schema: COLLABORATION_NETWORK_PROFILE_SCHEMA.to_string(),
            network_id: network_id.to_string(),
            revision: 1,
            previous_profile_sha256: None,
            signer_did: signer_did.clone(),
            bootstrap_peers,
            default_conversation: None,
        };
        let payload = canonical_collaboration_network_profile_payload_bytes(&profile).unwrap();
        let (signature, signer_did) = domain_separated_sign(
            trusted_signing_key,
            COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
            &payload,
        );
        match validate_collaboration_network_profile(
            Some(
                &serde_json::to_vec(
                    &serde_json::to_value(SignedCollaborationNetworkProfile {
                        payload: profile,
                        signature,
                        signer_did,
                    })
                    .unwrap(),
                )
                .unwrap(),
            ),
            network_id,
            &[crate::crypto::encode_signing_key_did(trusted_signing_key)],
            None,
        )
        .unwrap()
        {
            CollaborationNetworkProfileMode::Configured(profile) => profile,
            CollaborationNetworkProfileMode::Isolated => panic!("expected configured profile"),
        }
    }

    #[tokio::test]
    async fn services_get_the_local_node_while_the_relay_is_silent() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let (_registry, service, _store, node) =
            discovery_service(&temp.path().join("home"), &trusted, &key, vec![]).await;
        crate::carrier::start_relay_wait(&node.endpoint);
        let ticket = tokio::task::spawn_blocking(move || service.private_local_ticket_blocking())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ticket.node_id, node.endpoint.id().to_string());
        node.shutdown().await;
    }

    async fn ticket_from_peer_provider(registry: &ProviderRegistry) -> CollaborationBootstrapPeer {
        let response = registry
            .send_raw("peer", &serde_json::json!({"op":"get_ticket"}))
            .await
            .unwrap();
        CollaborationBootstrapPeer {
            node_id: response["data"]["node_id"].as_str().unwrap().to_string(),
            connect_ticket: response["data"]["ticket"].as_str().unwrap().to_string(),
        }
    }

    pub(crate) async fn discovery_service(
        root: &Path,
        trusted_signing_key: &SigningKey,
        device_signing_key: &SigningKey,
        bootstrap_peers: Vec<CollaborationBootstrapPeer>,
    ) -> (
        Arc<ProviderRegistry>,
        CollaborationDiscoveryService,
        Arc<CollaborationContactStore>,
        crate::carrier::CarrierNode,
    ) {
        std::fs::create_dir_all(root).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let did = crate::crypto::encode_signing_key_did(device_signing_key);
        let principal_id = format!("person:local:{}", &did[8..16]);
        let protection = crate::auth::store_test_principal_root_protection(root, &principal_id);
        let local_profile =
            verified_discovery_profile(device_signing_key, "Bootstrap", Some("bootstrap"));
        discovery_service_with_identity(
            root,
            trusted_signing_key,
            device_signing_key,
            bootstrap_peers,
            &principal_id,
            &protection.localhost_root,
            local_profile,
        )
        .await
    }

    type DiscoveryHome = (
        Arc<ProviderRegistry>,
        CollaborationDiscoveryService,
        Arc<CollaborationContactStore>,
        crate::carrier::CarrierNode,
    );

    /// The same live runtime as [`discovery_service`], scoped to an identity
    /// the caller prepared — used by fixtures whose Profile is the durable
    /// on-disk authority rather than an ad-hoc signed document.
    pub(crate) async fn discovery_service_with_identity(
        root: &Path,
        trusted_signing_key: &SigningKey,
        device: impl Into<DidSigner>,
        bootstrap_peers: Vec<CollaborationBootstrapPeer>,
        principal_id: &str,
        localhost_root: &str,
        local_profile: VerifiedCollaborationProfileDocument,
    ) -> DiscoveryHome {
        let device: DidSigner = device.into();
        std::fs::create_dir_all(root).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let profile = signed_profile(NETWORK, trusted_signing_key, bootstrap_peers);
        let registry = Arc::new(ProviderRegistry::new());
        let did = device.did().to_string();
        let node = start_carrier_node_with_registry(
            device.clone(),
            &did,
            root.to_path_buf(),
            Some(Arc::downgrade(&registry)),
        )
        .await
        .unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                    node.endpoint.clone(),
                    Arc::downgrade(&registry),
                ),
            ))
            .await;
        registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let store = Arc::new(
            CollaborationContactStore::new(
                root,
                principal_id,
                localhost_root,
                profile.clone(),
                &local_profile,
                &did,
            )
            .unwrap(),
        );
        let service = CollaborationDiscoveryService::new(device, profile, registry.clone())
            .await
            .unwrap();
        (registry, service, store, node)
    }

    pub(crate) struct DirectPeerPair {
        pub(crate) key_a: SigningKey,
        pub(crate) key_b: SigningKey,
        pub(crate) registry_a: Arc<ProviderRegistry>,
        pub(crate) registry_b: Arc<ProviderRegistry>,
        pub(crate) service_a: CollaborationDiscoveryService,
        pub(crate) service_b: CollaborationDiscoveryService,
        pub(crate) store_a: Arc<CollaborationContactStore>,
        pub(crate) store_b: Arc<CollaborationContactStore>,
        pub(crate) profile_a: VerifiedCollaborationProfileDocument,
        pub(crate) profile_b: VerifiedCollaborationProfileDocument,
        pub(crate) conversation_id: String,
        pub(crate) _node_a: crate::carrier::CarrierNode,
        pub(crate) _node_b: crate::carrier::CarrierNode,
    }

    pub(crate) struct SameRuntimeProfilePair {
        pub(crate) endpoint_key: SigningKey,
        pub(crate) profile_key_b: SigningKey,
        pub(crate) registry: Arc<ProviderRegistry>,
        pub(crate) service: CollaborationDiscoveryService,
        pub(crate) store_a: Arc<CollaborationContactStore>,
        pub(crate) store_b: Arc<CollaborationContactStore>,
        pub(crate) profile_a: VerifiedCollaborationProfileDocument,
        pub(crate) profile_b: VerifiedCollaborationProfileDocument,
        pub(crate) conversation_id: String,
        pub(crate) node: Option<crate::carrier::CarrierNode>,
    }

    /// A real passkey principal on disk for a fixture's principal id, so a
    /// Runtime-owned context can prove its authority the way production
    /// does — and so revoking that passkey can be seen to stop delivery.
    pub(crate) fn fixture_passkey_proof_binding(
        root: &Path,
        principal_id: &str,
        label: &str,
    ) -> String {
        let now = crate::auth::now_ts();
        let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: format!("{label}-credential"),
                public_key: format!("{label}-public-key"),
                sign_count: 1,
                user_verified: true,
                origin: "https://elastos.elacitylabs.com".to_string(),
                rp_id: "elastos.elacitylabs.com".to_string(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            },
        );
        crate::auth::upsert_principal_for_binding_as_role_named(
            root,
            binding,
            principal_id.to_string(),
            crate::auth::RuntimePrincipalRole::Admin,
            Some(label),
            now,
        )
        .unwrap()
        .proof_binding_id
    }

    /// Each of two nodes knows the address that the other has published.
    pub(crate) async fn introduce(
        a: &crate::carrier::CarrierNode,
        b: &crate::carrier::CarrierNode,
    ) {
        use crate::carrier::tests::wait_for_direct_endpoint_addr;
        a.memory_lookup
            .add_endpoint_info(wait_for_direct_endpoint_addr(&b.endpoint).await);
        b.memory_lookup
            .add_endpoint_info(wait_for_direct_endpoint_addr(&a.endpoint).await);
    }

    pub(crate) async fn direct_peer_pair(root: &Path) -> DirectPeerPair {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let key_a = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let key_b = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let (registry_a, service_a, store_a, node_a) =
            discovery_service(&root.join("a"), &trusted, &key_a, vec![]).await;
        let (registry_b, service_b, store_b, node_b) =
            discovery_service(&root.join("b"), &trusted, &key_b, vec![]).await;
        let profile_a = service_profile(&service_a, "Alice", Some("alice"));
        let profile_b = service_profile(&service_b, "Bob", Some("bob"));
        let now = current_timestamp();
        let advertisement = service_b
            .authority
            .prepare_advertisement(&profile_b, now)
            .unwrap();
        store_b
            .store_local_advertisement(&advertisement, now)
            .unwrap();
        let verified_advertisement = verify_collaboration_discovery_advertisement(
            &advertisement,
            &service_b.authority.profile,
            now,
        )
        .unwrap();
        let request = service_a
            .authority
            .prepare_contact_request(&verified_advertisement, &profile_a, now)
            .unwrap();
        store_a
            .record_outgoing_contact_request(&request, &advertisement, now)
            .unwrap();
        store_b
            .record_incoming_contact_request(&request, now)
            .unwrap();
        let verified_request = verify_collaboration_contact_request(
            &request,
            &service_a.authority.profile,
            &verified_advertisement,
            now,
        )
        .unwrap();
        let decision = service_b
            .authority
            .prepare_contact_decision_receipt(
                &verified_request,
                &profile_b,
                CollaborationContactDecision::Accepted,
                now,
            )
            .unwrap();
        store_b
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        store_a
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        let contacts_a = store_a.snapshot().unwrap();
        let contacts_b = store_b.snapshot().unwrap();
        assert_eq!(contacts_a.contacts().len(), 1);
        assert_eq!(contacts_b.contacts().len(), 1);
        let conversation_id = contacts_a.contacts()[0].conversation_id().to_string();
        assert_eq!(conversation_id, contacts_b.contacts()[0].conversation_id());
        service_a
            .direct_messages
            .register_verified_context_for_test(store_a.clone(), profile_a.clone())
            .unwrap();
        service_b
            .direct_messages
            .register_verified_context_for_test(store_b.clone(), profile_b.clone())
            .unwrap();
        // Seed each node's address book with the other's endpoint address so
        // peer resolution is deterministic instead of depending on live
        // mDNS/DNS discovery latency. An endpoint can publish its address a
        // moment after it is bound.
        introduce(&node_a, &node_b).await;
        DirectPeerPair {
            key_a,
            key_b,
            registry_a,
            registry_b,
            service_a,
            service_b,
            store_a,
            store_b,
            profile_a,
            profile_b,
            conversation_id,
            _node_a: node_a,
            _node_b: node_b,
        }
    }

    /// Two accepted Profiles hosted by one Runtime and one Carrier endpoint.
    /// The Profiles remain distinct person identities while Runtime owns their
    /// shared endpoint route and provider lifecycle.
    pub(crate) async fn same_runtime_profile_pair(root: &Path) -> SameRuntimeProfilePair {
        std::fs::create_dir_all(root).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let endpoint_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile_key_a = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile_key_b = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let endpoint_did = crate::crypto::encode_signing_key_did(&endpoint_key);
        let now = current_timestamp();
        let profile_a = signed_profile_document_for_test(
            &profile_key_a,
            "Alice",
            Some("alice"),
            1,
            None,
            now,
            vec![endpoint_did.clone()],
        )
        .unwrap();
        let profile_b = signed_profile_document_for_test(
            &profile_key_b,
            "Bob",
            Some("bob"),
            1,
            None,
            now,
            vec![endpoint_did.clone()],
        )
        .unwrap();
        let network = signed_profile(NETWORK, &trusted, vec![]);
        let registry = Arc::new(ProviderRegistry::new());
        let node = start_carrier_node_with_registry(
            &endpoint_key,
            &endpoint_did,
            root.to_path_buf(),
            Some(Arc::downgrade(&registry)),
        )
        .await
        .unwrap();
        registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                    node.endpoint.clone(),
                    Arc::downgrade(&registry),
                ),
            ))
            .await;

        let principal_a = format!("person:local:{}", &profile_a.document().profile_did[8..16]);
        let principal_b = format!("person:local:{}", &profile_b.document().profile_did[8..16]);
        let protection_a = crate::auth::store_test_principal_root_protection(root, &principal_a);
        let protection_b = crate::auth::store_test_principal_root_protection(root, &principal_b);
        let store_a = Arc::new(
            CollaborationContactStore::new(
                root,
                &principal_a,
                &protection_a.localhost_root,
                network.clone(),
                &profile_a,
                &endpoint_did,
            )
            .unwrap(),
        );
        let store_b = Arc::new(
            CollaborationContactStore::new(
                root,
                &principal_b,
                &protection_b.localhost_root,
                network.clone(),
                &profile_b,
                &endpoint_did,
            )
            .unwrap(),
        );
        let service = CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&endpoint_key.to_bytes()),
            network,
            registry,
        )
        .await
        .unwrap();

        let advertisement = service
            .authority
            .prepare_advertisement(&profile_b, now)
            .unwrap();
        store_b
            .store_local_advertisement(&advertisement, now)
            .unwrap();
        let verified_advertisement = verify_collaboration_discovery_advertisement(
            &advertisement,
            &service.authority.profile,
            now,
        )
        .unwrap();
        let request = service
            .authority
            .prepare_contact_request(&verified_advertisement, &profile_a, now)
            .unwrap();
        store_a
            .record_outgoing_contact_request(&request, &advertisement, now)
            .unwrap();
        store_b
            .record_incoming_contact_request(&request, now)
            .unwrap();
        let verified_request = verify_collaboration_contact_request(
            &request,
            &service.authority.profile,
            &verified_advertisement,
            now,
        )
        .unwrap();
        let decision = service
            .authority
            .prepare_contact_decision_receipt(
                &verified_request,
                &profile_b,
                CollaborationContactDecision::Accepted,
                now,
            )
            .unwrap();
        store_b
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        store_a
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        let conversation_id = store_a.snapshot().unwrap().contacts()[0]
            .conversation_id()
            .to_string();
        assert_eq!(
            conversation_id,
            store_b.snapshot().unwrap().contacts()[0].conversation_id()
        );
        service
            .direct_messages
            .register_verified_context_for_test(store_a.clone(), profile_a.clone())
            .unwrap();
        service
            .direct_messages
            .register_verified_context_for_test(store_b.clone(), profile_b.clone())
            .unwrap();
        service
            .profile_updates
            .register_verified_context_for_test(store_a.clone(), profile_a.clone())
            .unwrap();
        service
            .profile_updates
            .register_verified_context_for_test(store_b.clone(), profile_b.clone())
            .unwrap();

        SameRuntimeProfilePair {
            endpoint_key,
            profile_key_b,
            registry: service.registry.clone(),
            service,
            store_a,
            store_b,
            profile_a,
            profile_b,
            conversation_id,
            node: Some(node),
        }
    }

    /// A runtime identity whose Profile is the durable on-disk authority: a
    /// real device key, a protected principal root, a passkey proof binding,
    /// and a signed Profile bundle written through `update_profile_authority`.
    pub(crate) struct DurableProfileIdentity {
        pub(crate) device_key: SigningKey,
        pub(crate) principal_id: String,
        pub(crate) localhost_root: String,
        pub(crate) proof_binding_id: String,
        pub(crate) profile: VerifiedCollaborationProfileDocument,
    }

    pub(crate) struct DurableHomeSessionGrant {
        pub(crate) session_id: String,
        pub(crate) grant_id: String,
    }

    pub(crate) fn durable_profile_identity(
        root: &Path,
        display_name: &str,
        handle: Option<&str>,
        now: u64,
    ) -> DurableProfileIdentity {
        std::fs::create_dir_all(root).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (device_key, _) = elastos_identity::load_or_create_did(root).unwrap();
        let did = crate::crypto::encode_signing_key_did(&device_key);
        let principal_id = format!("person:local:{}", &did[8..16]);
        durable_identity_of(root, display_name, handle, principal_id, now)
    }

    /// A new device for a person who has a principal already.
    pub(crate) fn durable_profile_identity_for_person(
        root: &Path,
        display_name: &str,
        principal_id: &str,
        now: u64,
    ) -> DurableProfileIdentity {
        durable_identity_of(root, display_name, None, principal_id.to_string(), now)
    }

    fn durable_identity_of(
        root: &Path,
        display_name: &str,
        handle: Option<&str>,
        principal_id: String,
        now: u64,
    ) -> DurableProfileIdentity {
        std::fs::create_dir_all(root).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (device_key, _) = elastos_identity::load_or_create_did(root).unwrap();
        let did = crate::crypto::encode_signing_key_did(&device_key);
        let protection = crate::auth::store_test_principal_root_protection(root, &principal_id);
        let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: format!("credential:{}", &did[8..16]),
                public_key: "durable-profile-test-public-key".to_string(),
                sign_count: 1,
                user_verified: true,
                origin: "https://elastos.elacitylabs.com".to_string(),
                rp_id: "elastos.elacitylabs.com".to_string(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            },
        );
        let proof_binding_id = crate::auth::upsert_principal_for_binding_as_role_named(
            root,
            binding,
            principal_id.clone(),
            crate::auth::RuntimePrincipalRole::Admin,
            Some(display_name),
            now,
        )
        .unwrap()
        .proof_binding_id;
        let profile = crate::collaboration_profile_authority::update_profile_authority(
            root,
            &principal_id,
            &protection.localhost_root,
            &proof_binding_id,
            display_name,
            handle,
            now,
        )
        .unwrap();
        DurableProfileIdentity {
            device_key,
            principal_id,
            localhost_root: protection.localhost_root,
            proof_binding_id,
            profile,
        }
    }

    pub(crate) fn store_home_session_grant_for_test(
        data_dir: &Path,
        identity: &DurableProfileIdentity,
        label: &str,
        now: u64,
    ) -> DurableHomeSessionGrant {
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: format!("grant:{label}:{now}"),
            session_id: format!("auth:{label}:{now}"),
            principal_did: None,
            principal_id: identity.principal_id.clone(),
            proof_binding_id: identity.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 12 * 60 * 60,
            apps: vec!["home".to_string()],
        };
        crate::auth::store_session_grant(data_dir, grant.clone()).unwrap();
        DurableHomeSessionGrant {
            session_id: grant.session_id,
            grant_id: grant.grant_id,
        }
    }

    pub(crate) struct DurableProfilePeerPair {
        pub(crate) trusted: SigningKey,
        pub(crate) identity_a: DurableProfileIdentity,
        pub(crate) identity_b: DurableProfileIdentity,
        pub(crate) service_a: CollaborationDiscoveryService,
        pub(crate) service_b: CollaborationDiscoveryService,
        pub(crate) store_a: Arc<CollaborationContactStore>,
        pub(crate) store_b: Arc<CollaborationContactStore>,
        pub(crate) conversation_id: String,
        pub(crate) _node_a: crate::carrier::CarrierNode,
        pub(crate) _node_b: crate::carrier::CarrierNode,
    }

    /// Two live runtimes with an accepted pair whose Profiles are the durable
    /// on-disk authorities — the state a Profile update announcement reads.
    pub(crate) async fn durable_profile_peer_pair(root: &Path) -> DurableProfilePeerPair {
        durable_profile_peer_pair_after_renames(root, &[]).await
    }

    /// The same pair, but Bob took these names one after another before the two
    /// met.
    pub(crate) async fn durable_profile_peer_pair_after_renames(
        root: &Path,
        renames: &[&str],
    ) -> DurableProfilePeerPair {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let now = current_timestamp();
        let identity_a = durable_profile_identity(&root.join("a"), "Alice", Some("alice"), now);
        let started = now - renames.len() as u64;
        let mut identity_b = durable_profile_identity(&root.join("b"), "Bob", Some("bob"), started);
        for (second, name) in (started + 1..).zip(renames) {
            identity_b.profile = crate::collaboration_profile_authority::update_profile_authority(
                &root.join("b"),
                &identity_b.principal_id,
                &identity_b.localhost_root,
                &identity_b.proof_binding_id,
                name,
                None,
                second,
            )
            .unwrap();
        }
        let (_registry_a, service_a, store_a, node_a) = discovery_service_with_identity(
            &root.join("a"),
            &trusted,
            &identity_a.device_key,
            vec![],
            &identity_a.principal_id,
            &identity_a.localhost_root,
            identity_a.profile.clone(),
        )
        .await;
        let (_registry_b, service_b, store_b, node_b) = discovery_service_with_identity(
            &root.join("b"),
            &trusted,
            &identity_b.device_key,
            vec![],
            &identity_b.principal_id,
            &identity_b.localhost_root,
            identity_b.profile.clone(),
        )
        .await;
        let advertisement = service_b
            .authority
            .prepare_advertisement(&identity_b.profile, now)
            .unwrap();
        store_b
            .store_local_advertisement(&advertisement, now)
            .unwrap();
        let verified_advertisement = verify_collaboration_discovery_advertisement(
            &advertisement,
            &service_b.authority.profile,
            now,
        )
        .unwrap();
        let request = service_a
            .authority
            .prepare_contact_request(&verified_advertisement, &identity_a.profile, now)
            .unwrap();
        store_a
            .record_outgoing_contact_request(&request, &advertisement, now)
            .unwrap();
        store_b
            .record_incoming_contact_request(&request, now)
            .unwrap();
        let verified_request = verify_collaboration_contact_request(
            &request,
            &service_a.authority.profile,
            &verified_advertisement,
            now,
        )
        .unwrap();
        let decision = service_b
            .authority
            .prepare_contact_decision_receipt(
                &verified_request,
                &identity_b.profile,
                CollaborationContactDecision::Accepted,
                now,
            )
            .unwrap();
        store_b
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        store_a
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        let contacts_a = store_a.snapshot().unwrap();
        let contacts_b = store_b.snapshot().unwrap();
        assert_eq!(contacts_a.contacts().len(), 1);
        assert_eq!(contacts_b.contacts().len(), 1);
        let conversation_id = contacts_a.contacts()[0].conversation_id().to_string();
        assert_eq!(conversation_id, contacts_b.contacts()[0].conversation_id());
        introduce(&node_a, &node_b).await;
        DurableProfilePeerPair {
            trusted,
            identity_a,
            identity_b,
            service_a,
            service_b,
            store_a,
            store_b,
            conversation_id,
            _node_a: node_a,
            _node_b: node_b,
        }
    }

    /// One Home of its own: a Profile on disk and no Community node.
    struct SoloHome {
        root: std::path::PathBuf,
        identity: DurableProfileIdentity,
        registry: Arc<ProviderRegistry>,
        service: CollaborationDiscoveryService,
        store: Arc<CollaborationContactStore>,
    }

    impl SoloHome {
        async fn new(
            root: &Path,
            network: &VerifiedCollaborationNetworkProfile,
            name: &str,
            now: u64,
        ) -> Self {
            let root = root.join(name);
            let identity = durable_profile_identity(&root, name, None, now);
            let registry = Arc::new(ProviderRegistry::new());
            let service = CollaborationDiscoveryService::new(
                SigningKey::from_bytes(&identity.device_key.to_bytes()),
                network.clone(),
                registry.clone(),
            )
            .await
            .unwrap();
            let store = Arc::new(
                CollaborationContactStore::new(
                    &root,
                    &identity.principal_id,
                    &identity.localhost_root,
                    network.clone(),
                    &identity.profile,
                    &crate::crypto::encode_signing_key_did(&identity.device_key),
                )
                .unwrap(),
            );
            Self {
                root,
                identity,
                registry,
                service,
                store,
            }
        }

        fn did(&self) -> &str {
            self.store.local_profile_did()
        }

        /// The owner is signed in, so the worker's passes include them.
        fn sign_in(&self, now: u64) {
            let grant = store_home_session_grant_for_test(&self.root, &self.identity, "owner", now);
            self.service
                .register_sync_context(
                    self.store.clone(),
                    self.identity.profile.clone(),
                    &grant.session_id,
                    Some(&self.identity.proof_binding_id),
                    &grant.grant_id,
                    now,
                )
                .unwrap();
        }

        fn contact_dids(&self) -> Vec<String> {
            self.store
                .snapshot()
                .unwrap()
                .contacts()
                .iter()
                .map(|contact| contact.remote_profile_did().to_string())
                .collect()
        }

        /// This Home asks `party` by DID and holds their acceptance. Returns
        /// the request and the answer.
        fn befriend(
            &self,
            authority: &CollaborationDiscoveryAuthority,
            party: &VerifiedCollaborationProfileDocument,
            now: u64,
        ) -> (Vec<u8>, Vec<u8>) {
            let request = self
                .service
                .authority
                .prepare_profile_contact_request(
                    &party.document().profile_did,
                    &self.identity.profile,
                    now,
                )
                .unwrap();
            self.store
                .record_outgoing_profile_contact_request(&request, now)
                .unwrap();
            let verified = verify_collaboration_profile_contact_request(
                &request,
                &self.service.authority.profile,
                now,
            )
            .unwrap();
            let answer = authority
                .prepare_profile_contact_decision_receipt(
                    &verified,
                    party,
                    CollaborationContactDecision::Accepted,
                    now,
                )
                .unwrap();
            self.store
                .record_profile_contact_decision(
                    &answer,
                    &signed_profile_bytes(party).unwrap(),
                    now,
                )
                .unwrap();
            (request, answer)
        }
    }

    async fn ask_once(from: &SoloHome, to: &SoloHome, now: u64) -> Vec<u8> {
        let result = from
            .service
            .send_profile_contact_request(&from.store, to.did(), &[], &from.identity.profile, now)
            .await
            .unwrap();
        assert_eq!(result, ProfileContactRequestOutcome::Requested);
        let mut requests = from
            .store
            .resendable_outgoing_profile_contact_requests(now)
            .unwrap();
        assert_eq!(requests.len(), 1);
        requests.remove(0)
    }

    #[tokio::test]
    async fn contact_order_crossed_requests_stay_settled_and_only_the_new_one_arrives() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let now = current_timestamp();
        for (a, b, removed_here) in [
            (now, now, true),
            (now + 10, now, false),
            (now, now + 10, true),
        ] {
            let root = temp.path().join(format!("{a}-{b}"));
            let alice = SoloHome::new(&root, &network, "Alice", now).await;
            let bob = SoloHome::new(&root, &network, "Bob", now).await;
            let first = ask_once(&alice, &bob, a).await;
            let other = ask_once(&bob, &alice, b).await;
            let deliver = |request: &[u8]| {
                bob.store
                    .record_incoming_profile_contact_request(request, b)
                    .unwrap();
                bob.store.pending_incoming_requests(b).unwrap().len()
            };
            assert_eq!(deliver(&first), 1);
            alice
                .store
                .record_incoming_profile_contact_request(&other, a)
                .unwrap();
            alice
                .service
                .submit_contact_decision(
                    &alice.store,
                    &alice.identity.profile,
                    &collaboration_message_envelope_sha256(&other),
                    CollaborationContactDecision::Accepted,
                    a,
                )
                .await
                .unwrap();
            let answer = alice
                .store
                .resendable_profile_contact_decisions(a)
                .unwrap()
                .remove(0);
            bob.store
                .record_profile_contact_decision(&answer.receipt, &answer.recipient_profile, b)
                .unwrap();
            assert_eq!(bob.contact_dids(), [alice.did()]);
            assert_eq!(deliver(&first), 0, "a contact still waits in Inbox");

            let (from, to, at, received) = if removed_here {
                (&alice, &bob, a, b)
            } else {
                (&bob, &alice, b, a)
            };
            from.service
                .remove_contact(&from.store, &from.identity.profile, to.did(), at)
                .await
                .unwrap();
            let removal = from
                .store
                .resendable_contact_revocations(1)
                .unwrap()
                .remove(0);
            to.store
                .apply_remote_contact_revocation(
                    &removal.envelope,
                    from.store.local_device_did(),
                    received,
                )
                .unwrap();
            assert!(alice.contact_dids().is_empty() && bob.contact_dids().is_empty());
            assert_eq!(deliver(&first), 0, "a settled request came back");
            let next = ask_once(&alice, &bob, now).await;
            assert_eq!(deliver(&next), 1);
            let waiting = bob.store.pending_incoming_requests(b).unwrap();
            assert_eq!(
                waiting[0].request_hash(),
                collaboration_message_envelope_sha256(&next)
            );
        }
    }

    #[tokio::test]
    async fn contact_order_lookup_and_send_agree_after_a_large_clock_correction() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let now = current_timestamp();
        let alice = SoloHome::new(temp.path(), &network, "Alice", now).await;
        let bob = SoloHome::new(temp.path(), &network, "Bob", now).await;
        let profile = &alice.identity.profile;
        alice.befriend(&bob.service.authority, &bob.identity.profile, now);
        alice
            .service
            .remove_contact(&alice.store, profile, bob.did(), now + 3600)
            .await
            .unwrap();
        let lookup = alice
            .service
            .look_up_profile_contact(&alice.store, bob.did(), &[], profile, now)
            .await
            .unwrap_err();
        let send = alice
            .service
            .send_profile_contact_request(&alice.store, bob.did(), &[], profile, now)
            .await
            .unwrap_err();
        assert!(lookup.to_string().contains("clock"));
        assert_eq!(lookup.to_string(), send.to_string());
        assert!(alice
            .store
            .outgoing_pending_requests(now)
            .unwrap()
            .is_empty());

        // Bob can still ask and Alice can answer with her corrected clock.
        let request = ask_once(&bob, &alice, now + 1).await;
        alice
            .store
            .record_incoming_profile_contact_request(&request, now)
            .unwrap();
        alice
            .service
            .submit_contact_decision(
                &alice.store,
                profile,
                &collaboration_message_envelope_sha256(&request),
                CollaborationContactDecision::Accepted,
                now,
            )
            .await
            .unwrap();
        assert_eq!(alice.contact_dids(), [bob.did()]);
    }

    /// Homes joined by their providers alone. A `silent` one takes a call and
    /// never answers it, as Carrier reports it: the caller's answer wait
    /// passes, and without one the call goes on.
    #[derive(Default)]
    struct SoloCarrier {
        from: String,
        homes: HashMap<String, Arc<ProviderRegistry>>,
        silent: HashSet<String>,
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl elastos_runtime::provider::ProviderCarrierInvoker for SoloCarrier {
        async fn remember_peer_ticket(&self, _: &str, _: &str) -> Result<(), ProviderError> {
            Ok(())
        }

        async fn invoke_carrier_provider(
            &self,
            route: &ProviderCarrierRoute,
            invocation: &ProviderInvocation,
            mut request: serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            let ProviderCarrierRoute::PeerDid { peer_did, .. } = route else {
                panic!("a Home is called by its DID");
            };
            self.calls.lock().unwrap().push(invocation.op.clone());
            if self.silent.contains(peer_did) {
                match route.reply_wait_ms() {
                    Some(wait) => sleep(Duration::from_millis(wait)).await,
                    None => std::future::pending().await,
                }
                return Err(ProviderError::Io(std::io::ErrorKind::TimedOut.into()));
            }
            let home = self
                .homes
                .get(peer_did)
                .ok_or_else(|| ProviderError::Unavailable("no such Home".to_string()))?;
            request["_runtime_invocation"]["carrier"] =
                serde_json::json!({ "source_endpoint_did": self.from });
            home.send_raw(&invocation.target, &request).await
        }
    }

    /// Bob asks Alice by DID and switches off. Alice accepts in time. Bob is
    /// back only when the request is over and no Community node holds the
    /// answer: both are contacts, and Alice's message arrives.
    #[tokio::test]
    async fn an_acceptance_reaches_an_asker_who_was_away_past_the_request() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let now = current_timestamp();
        let asked = now - COLLABORATION_PROFILE_CONTACT_REQUEST_TTL_SECS - 3_600;
        let alice = SoloHome::new(temp.path(), &network, "Alice", asked).await;
        let bob = SoloHome::new(temp.path(), &network, "Bob", asked).await;
        bob.service
            .send_profile_contact_request(
                &bob.store,
                alice.did(),
                &[],
                &bob.identity.profile,
                asked,
            )
            .await
            .unwrap();
        let request = bob
            .store
            .resendable_outgoing_profile_contact_requests(asked)
            .unwrap()
            .remove(0);
        let accepted = asked + 20 * 60;
        alice
            .store
            .record_incoming_profile_contact_request(&request, accepted)
            .unwrap();
        alice
            .service
            .submit_contact_decision(
                &alice.store,
                &alice.identity.profile,
                &collaboration_message_envelope_sha256(&request),
                CollaborationContactDecision::Accepted,
                accepted,
            )
            .await
            .unwrap();

        // Bob's Home writes its contact list before anything can reach it.
        bob.store.set_discovery_enabled(true, now).unwrap();
        assert!(bob.store.outgoing_pending_requests(now).unwrap().is_empty());
        assert!(bob.contact_dids().is_empty());
        assert_eq!(
            bob.service
                .register_runtime_owned_contexts(&bob.root)
                .unwrap(),
            1
        );
        alice
            .registry
            .set_carrier_invoker(Arc::new(SoloCarrier {
                from: alice.store.local_device_did().to_string(),
                homes: HashMap::from([(
                    bob.store.local_device_did().to_string(),
                    bob.registry.clone(),
                )]),
                ..SoloCarrier::default()
            }))
            .await;
        alice.sign_in(now);
        let conversation_id = alice.store.snapshot().unwrap().contacts()[0]
            .conversation_id()
            .to_string();
        let handed_over = || {
            alice.service.acceptance_outbox.lock().unwrap().marks[alice.did()]
                .values()
                .map(|mark| mark.delivered)
                .collect::<Vec<_>>()
        };
        alice.service.sync_registered_contexts_once(now).await;

        assert_eq!(bob.contact_dids(), [alice.did()]);
        assert_eq!(alice.contact_dids(), [bob.did()]);
        assert_eq!(handed_over(), [true]);
        assert_eq!(
            alice
                .service
                .direct_messages
                .send_text(alice.did(), "hello", &conversation_id, "Hello Bob", now)
                .await
                .unwrap(),
            crate::collaboration_direct_messages::DirectDeliveryStatus::ReceiptSettled
        );
    }

    /// The asker's Home takes only an acceptance, and only of a request it
    /// sent. Anything else changes nothing there.
    #[tokio::test]
    async fn an_answer_nobody_waits_for_makes_no_contact() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let now = current_timestamp();
        let bob = SoloHome::new(temp.path(), &network, "Bob", now).await;
        assert_eq!(
            bob.service
                .register_runtime_owned_contexts(&bob.root)
                .unwrap(),
            1
        );
        let alice = ProfileContactParty::new(&network, "Alice");
        let request = |now: u64| {
            bob.service
                .authority
                .prepare_profile_contact_request(&alice.did(), &bob.identity.profile, now)
                .unwrap()
        };
        let (sent, never_sent) = (request(now), request(now + 1));
        bob.store
            .record_outgoing_profile_contact_request(&sent, now)
            .unwrap();
        let caller = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .set_carrier_invoker(Arc::new(SoloCarrier {
                from: alice.device_did(),
                homes: HashMap::from([(
                    bob.store.local_device_did().to_string(),
                    bob.registry.clone(),
                )]),
                ..SoloCarrier::default()
            }))
            .await;
        let direct = CollaborationDirectMessageService::new(caller, network, registry.clone())
            .await
            .unwrap();
        for (request, decision, taken) in [
            (&sent, CollaborationContactDecision::Declined, false),
            (&never_sent, CollaborationContactDecision::Accepted, false),
            (&sent, CollaborationContactDecision::Accepted, true),
            // The same answer again is confirmed again.
            (&sent, CollaborationContactDecision::Accepted, true),
        ] {
            let verified = verify_collaboration_profile_contact_request(
                request,
                &bob.service.authority.profile,
                now + 1,
            )
            .unwrap();
            let handed_over = direct
                .deliver_contact_acceptance(
                    &crate::collaboration_contact_store::ProfileContactAcceptance {
                        request_hash: collaboration_message_envelope_sha256(request),
                        recipient_endpoint_did: bob.store.local_device_did().to_string(),
                        receipt: alice
                            .authority
                            .prepare_profile_contact_decision_receipt(
                                &verified,
                                &alice.profile,
                                decision,
                                now + 1,
                            )
                            .unwrap(),
                        recipient_profile: signed_profile_bytes(&alice.profile).unwrap(),
                    },
                )
                .await;
            assert_eq!(handed_over.is_ok(), taken, "{decision:?}: {handed_over:?}");
            assert_eq!(bob.contact_dids().len(), usize::from(taken));
        }
    }

    /// The Community node and two people's Homes take a call and never
    /// answer. The pass still ends, and Bob's message is confirmed in it,
    /// although a minute has passed since the pass began.
    #[tokio::test(start_paused = true)]
    async fn a_home_that_never_answers_holds_up_nobody_elses_messages() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let began = current_timestamp() - 60;
        let mut alice = SoloHome::new(temp.path(), &network, "Alice", began).await;
        let bob = SoloHome::new(temp.path(), &network, "Bob", began).await;
        let carol = ProfileContactParty::new(&network, "Carol");
        let dave = ProfileContactParty::new(&network, "Dave");
        let (request, answer) =
            alice.befriend(&bob.service.authority, &bob.identity.profile, began);
        bob.store
            .record_incoming_profile_contact_request(&request, began)
            .unwrap();
        bob.store
            .record_profile_contact_decision(
                &answer,
                &signed_profile_bytes(&bob.identity.profile).unwrap(),
                began,
            )
            .unwrap();
        alice.befriend(&carol.authority, &carol.profile, began);
        alice.befriend(&dave.authority, &dave.profile, began);
        alice
            .service
            .remove_contact(&alice.store, &alice.identity.profile, &dave.did(), began)
            .await
            .unwrap();
        assert_eq!(
            bob.service
                .register_runtime_owned_contexts(&bob.root)
                .unwrap(),
            1
        );

        let node = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        alice.service.bootstrap_peers = Arc::new(vec![CollaborationBootstrapPeer {
            node_id: iroh::SecretKey::from_bytes(&node.to_bytes())
                .public()
                .to_string(),
            connect_ticket: "unused".to_string(),
        }]);
        let carrier = Arc::new(SoloCarrier {
            from: alice.store.local_device_did().to_string(),
            homes: HashMap::from([(
                bob.store.local_device_did().to_string(),
                bob.registry.clone(),
            )]),
            silent: HashSet::from([
                crate::crypto::encode_signing_key_did(&node),
                carol.device_did(),
                dave.device_did(),
            ]),
            ..SoloCarrier::default()
        });
        alice.registry.set_carrier_invoker(carrier.clone()).await;
        alice.sign_in(began);
        let conversation_id = alice
            .store
            .snapshot()
            .unwrap()
            .contacts()
            .iter()
            .find(|contact| contact.remote_profile_did() == bob.did())
            .unwrap()
            .conversation_id()
            .to_string();
        let direct = &alice.service.direct_messages;
        direct
            .persist_outgoing_for_test(
                alice.did(),
                "hello",
                &conversation_id,
                bob.did(),
                "Hello Bob",
                began,
            )
            .unwrap();

        tokio::time::timeout(
            Duration::from_secs(120),
            alice.service.sync_registered_contexts_once(began),
        )
        .await
        .expect("the pass ends");
        let records = direct.records_for_test(alice.did(), began).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].receipt_settled, "Bob's message is confirmed");
        let calls = carrier.calls.lock().unwrap().clone();
        for op in [PROFILE_CONTACT_POLL_OP, "deliver", "revoke", "announce"] {
            assert!(calls.iter().any(|call| call == op), "{op}: {calls:?}");
        }
    }

    /// Alma was away and the listing expired, while the node still keeps a
    /// request that names it. The answer behind it arrives and Public works.
    #[tokio::test]
    async fn a_request_for_an_expired_listing_holds_up_neither_answers_nor_public() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let relay = seed.restart_relay().await;
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Alma", Some("alma"));
        let alma = profile.document().profile_did.clone();
        let now = current_timestamp();
        let cara = ProfileContactParty::new(&seed.network, "Cara");
        let late = ProfileContactParty::new(&seed.network, "Late");
        let kept = |listing: &[u8], request: Vec<u8>, at: u64| {
            let listing = CachedAdvertisement {
                envelope_bytes: listing.to_vec(),
                verified: verify_collaboration_discovery_advertisement(listing, &seed.network, at)
                    .unwrap(),
            };
            RelayContactRequest {
                verified: verify_collaboration_contact_request(
                    &request,
                    &seed.network,
                    &listing.verified,
                    at,
                )
                .unwrap(),
                envelope_bytes: request,
                advertisement: listing,
            }
        };
        let request_for = |from: &CollaborationDiscoveryAuthority,
                           who: &VerifiedCollaborationProfileDocument,
                           listing: &[u8],
                           at: u64| {
            let listing =
                verify_collaboration_discovery_advertisement(listing, &seed.network, at).unwrap();
            from.prepare_contact_request(&listing, who, at).unwrap()
        };

        let away = now - COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS - 60;
        let expired_listing = service
            .authority
            .prepare_advertisement(&profile, away)
            .unwrap();
        let late_request = kept(
            &expired_listing,
            request_for(&late.authority, &late.profile, &expired_listing, away),
            away,
        );
        let cara_listing = cara
            .authority
            .prepare_advertisement(&cara.profile, now)
            .unwrap();
        let asked = request_for(&service.authority, &profile, &cara_listing, now);
        store
            .record_outgoing_contact_request(&asked, &cara_listing, now)
            .unwrap();
        let asked = kept(&cara_listing, asked, now);
        let answer = cara
            .authority
            .prepare_contact_decision_receipt(
                &asked.verified,
                &cara.profile,
                CollaborationContactDecision::Accepted,
                now,
            )
            .unwrap();
        {
            let mut state = relay.state.lock().unwrap();
            let late_hash = late_request
                .verified
                .message()
                .envelope_sha256()
                .to_string();
            let asked_hash = asked.verified.message().envelope_sha256().to_string();
            state.requests.insert(late_hash.clone(), late_request);
            state.requests.insert(asked_hash.clone(), asked);
            state
                .request_mailboxes
                .insert(alma.clone(), vec![late_hash]);
            state.decision_mailboxes.insert(
                alma,
                vec![RelayDecision {
                    envelope_bytes: answer,
                    request_hash: asked_hash,
                }],
            );
        }

        service
            .set_enabled(&store, &profile, true, now)
            .await
            .unwrap();
        let contacts = || store.snapshot().unwrap().contacts().to_vec();
        refresh_until(
            &service,
            &store,
            &profile,
            20,
            || {},
            || !contacts().is_empty(),
        )
        .await
        .expect("the answer arrives");
        assert_eq!(contacts()[0].remote_profile_did(), cara.did());
        let status = service
            .refresh(&store, &profile, current_timestamp())
            .await
            .expect("Public works");
        assert!(status.available());
        assert!(status.incoming_requests().is_empty());
    }

    pub(crate) fn add_offline_accepted_contact(pair: &DirectPeerPair) -> (String, String) {
        add_offline_contact_for(&pair.service_a, &pair.store_a, &pair.profile_a)
    }

    /// One more accepted contact of `local_profile`, on a Home that never answers.
    pub(crate) fn add_offline_contact_for(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        local_profile: &VerifiedCollaborationProfileDocument,
    ) -> (String, String) {
        let key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&key.to_bytes()),
            service.authority.profile.clone(),
        );
        let profile = verified_discovery_profile(&key, "Offline", Some("offline"));
        let now = current_timestamp();
        let advertisement = authority.prepare_advertisement(&profile, now).unwrap();
        let verified_advertisement = verify_collaboration_discovery_advertisement(
            &advertisement,
            &service.authority.profile,
            now,
        )
        .unwrap();
        let request = service
            .authority
            .prepare_contact_request(&verified_advertisement, local_profile, now)
            .unwrap();
        store
            .record_outgoing_contact_request(&request, &advertisement, now)
            .unwrap();
        let verified_request = verify_collaboration_contact_request(
            &request,
            &service.authority.profile,
            &verified_advertisement,
            now,
        )
        .unwrap();
        let decision = authority
            .prepare_contact_decision_receipt(
                &verified_request,
                &profile,
                CollaborationContactDecision::Accepted,
                now,
            )
            .unwrap();
        store
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        let conversation_id = store
            .snapshot()
            .unwrap()
            .contacts()
            .iter()
            .find(|contact| contact.remote_profile_did() == profile.document().profile_did)
            .unwrap()
            .conversation_id()
            .to_string();
        (profile.document().profile_did.clone(), conversation_id)
    }

    pub(crate) struct DirectGatewayPeerFixture {
        pub(crate) service: CollaborationDiscoveryService,
        pub(crate) store: Arc<CollaborationContactStore>,
        pub(crate) remote_key: SigningKey,
        pub(crate) remote_registry: Arc<ProviderRegistry>,
        pub(crate) conversation_id: String,
        /// The friend's own side of the chat, to look at what arrived.
        pub(crate) remote_chat: crate::collaboration_direct_messages::view::FriendChat,
        pub(crate) _local_node: crate::carrier::CarrierNode,
        pub(crate) _remote_node: crate::carrier::CarrierNode,
    }

    pub(crate) async fn direct_gateway_peer_fixture(
        data_root: &Path,
        principal_id: &str,
        localhost_root: &str,
        local_key: &SigningKey,
        local_profile: &VerifiedCollaborationProfileDocument,
    ) -> DirectGatewayPeerFixture {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let remote_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let remote_root = data_root.join("direct-api-remote");
        let (remote_registry, remote_service, remote_store, remote_node) =
            discovery_service(&remote_root, &trusted, &remote_key, vec![]).await;
        let remote_profile = service_profile(&remote_service, "Remote Person", Some("remote"));
        let network = remote_service.network_profile();
        let registry = Arc::new(ProviderRegistry::new());
        let local_did = crate::crypto::encode_signing_key_did(local_key);
        let local_node = crate::carrier::start_isolated_carrier_node_with_registry(
            local_key,
            &local_did,
            data_root.join("direct-api-carrier"),
            Some(Arc::downgrade(&registry)),
        )
        .await
        .unwrap();
        registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    local_node.endpoint.clone(),
                ),
            ))
            .await;
        registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(local_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let store = Arc::new(
            CollaborationContactStore::new(
                data_root,
                principal_id,
                localhost_root,
                network.clone(),
                local_profile,
                &local_did,
            )
            .unwrap(),
        );
        let service = CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&local_key.to_bytes()),
            network,
            registry,
        )
        .await
        .unwrap();
        let now = current_timestamp();
        let advertisement = remote_service
            .authority
            .prepare_advertisement(&remote_profile, now)
            .unwrap();
        remote_store
            .store_local_advertisement(&advertisement, now)
            .unwrap();
        let verified_advertisement = verify_collaboration_discovery_advertisement(
            &advertisement,
            &remote_service.authority.profile,
            now,
        )
        .unwrap();
        let request = service
            .authority
            .prepare_contact_request(&verified_advertisement, local_profile, now)
            .unwrap();
        store
            .record_outgoing_contact_request(&request, &advertisement, now)
            .unwrap();
        remote_store
            .record_incoming_contact_request(&request, now)
            .unwrap();
        let verified_request = verify_collaboration_contact_request(
            &request,
            &service.authority.profile,
            &verified_advertisement,
            now,
        )
        .unwrap();
        let decision = remote_service
            .authority
            .prepare_contact_decision_receipt(
                &verified_request,
                &remote_profile,
                CollaborationContactDecision::Accepted,
                now,
            )
            .unwrap();
        remote_store
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        store
            .record_contact_decision_receipt(&decision, now)
            .unwrap();
        let conversation_id = store.snapshot().unwrap().contacts()[0]
            .conversation_id()
            .to_string();
        service
            .direct_messages
            .register_verified_context_for_test(store.clone(), local_profile.clone())
            .unwrap();
        remote_service
            .direct_messages
            .register_verified_context_for_test(remote_store.clone(), remote_profile.clone())
            .unwrap();
        let remote_chat = remote_service
            .direct_messages
            .chat(&remote_store, &remote_profile, &conversation_id)
            .unwrap();
        assert!(remote_registry.schemes().await.iter().any(|scheme| {
            scheme == crate::collaboration_direct_messages::DIRECT_MESSAGE_PROVIDER_SCHEME
        }));
        // Wait for published direct addresses and seed delivery's peer-id lookup.
        let local_addr =
            crate::carrier::tests::wait_for_direct_endpoint_addr(&local_node.endpoint).await;
        let remote_addr =
            crate::carrier::tests::wait_for_direct_endpoint_addr(&remote_node.endpoint).await;
        local_node.memory_lookup.set_endpoint_info(remote_addr);
        remote_node.memory_lookup.set_endpoint_info(local_addr);
        DirectGatewayPeerFixture {
            service,
            store,
            remote_key,
            remote_registry,
            conversation_id,
            remote_chat,
            _local_node: local_node,
            _remote_node: remote_node,
        }
    }

    fn discovery_profile_signing_key(device_signing_key: &SigningKey) -> SigningKey {
        let mut seed = device_signing_key.to_bytes();
        seed[0] ^= 0xA5;
        seed[31] ^= 0x5A;
        SigningKey::from_bytes(&seed)
    }

    pub(crate) fn verified_discovery_profile(
        device_signing_key: &SigningKey,
        display_name: &str,
        handle: Option<&str>,
    ) -> VerifiedCollaborationProfileDocument {
        verified_discovery_profile_with(
            &discovery_profile_signing_key(device_signing_key),
            device_signing_key,
            display_name,
            handle,
            1,
            None,
            1,
        )
    }

    /// The same person after a rename: same Profile DID and signing key,
    /// a later revision, a different name.
    pub(crate) fn renamed_discovery_profile(
        device_signing_key: &SigningKey,
        display_name: &str,
        handle: Option<&str>,
        previous: &VerifiedCollaborationProfileDocument,
    ) -> VerifiedCollaborationProfileDocument {
        verified_discovery_profile_with(
            &discovery_profile_signing_key(device_signing_key),
            device_signing_key,
            display_name,
            handle,
            previous.document().revision + 1,
            Some(profile_hash(previous).as_str()),
            1,
        )
    }

    fn verified_discovery_profile_with(
        profile_signing_key: &SigningKey,
        device_signing_key: &SigningKey,
        display_name: &str,
        handle: Option<&str>,
        revision: u64,
        previous_profile_sha256: Option<&str>,
        updated_at: u64,
    ) -> VerifiedCollaborationProfileDocument {
        signed_profile_document_for_test(
            profile_signing_key,
            display_name,
            handle,
            revision,
            previous_profile_sha256,
            updated_at,
            vec![crate::crypto::encode_signing_key_did(device_signing_key)],
        )
        .unwrap()
    }

    fn device_key(service: &CollaborationDiscoveryService) -> &SigningKey {
        service.authority.signing_key.key_here().unwrap()
    }

    fn service_profile(
        service: &CollaborationDiscoveryService,
        display_name: &str,
        handle: Option<&str>,
    ) -> VerifiedCollaborationProfileDocument {
        verified_discovery_profile(device_key(service), display_name, handle)
    }

    pub(crate) fn profile_hash(profile: &VerifiedCollaborationProfileDocument) -> String {
        let bytes = serde_json::to_vec(profile.signed_envelope()).unwrap();
        format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)))
    }

    fn cached_advertisement(
        authority: &CollaborationDiscoveryAuthority,
        profile: &VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> CachedAdvertisement {
        let envelope_bytes = authority.prepare_advertisement(profile, now).unwrap();
        let verified =
            verify_collaboration_discovery_advertisement(&envelope_bytes, &authority.profile, now)
                .unwrap();
        CachedAdvertisement {
            envelope_bytes,
            verified,
        }
    }

    #[tokio::test]
    async fn read_only_status_matches_effective_stored_current_without_mutating_client_state() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let local_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let (_registry, service, store, _node) =
            discovery_service(temp.path(), &trusted, &local_key, Vec::new()).await;
        let local_profile = service_profile(&service, "Bootstrap", Some("bootstrap"));
        let now = current_timestamp();
        store.set_discovery_enabled(true, now).unwrap();
        let local_current = cached_advertisement(&service.authority, &local_profile, now);
        store
            .store_local_advertisement(&local_current.envelope_bytes, now)
            .unwrap();

        let remote_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let remote_profile = verified_discovery_profile(&remote_key, "Remote", Some("remote"));
        let remote_authority =
            CollaborationDiscoveryAuthority::new(remote_key, service.network_profile());
        let remote = cached_advertisement(&remote_authority, &remote_profile, now);
        {
            let mut states = service.state.lock().unwrap();
            let state =
                client_state_mut(&mut states, local_profile.document().profile_did.as_str())
                    .unwrap();
            state.current_advertisement = None;
            state
                .visible_advertisements
                .insert(remote_profile.document().profile_did.clone(), remote);
        }

        let before = service.client_state_snapshot_for_test();
        let status = service
            .read_only_status(store.as_ref(), &local_profile, now)
            .unwrap();
        assert_eq!(status.visible_people().len(), 1);
        assert_eq!(status.visible_people()[0].display_name(), "Remote");
        assert_eq!(
            status.expires_at(),
            Some(
                local_current
                    .verified
                    .message()
                    .envelope()
                    .payload
                    .expires_at
            )
        );
        assert_eq!(service.client_state_snapshot_for_test(), before);

        let expired = service
            .read_only_status(
                store.as_ref(),
                &local_profile,
                local_current
                    .verified
                    .message()
                    .envelope()
                    .payload
                    .expires_at,
            )
            .unwrap();
        assert!(expired.visible_people().is_empty());
        assert_eq!(expired.expires_at(), None);
        assert_eq!(service.client_state_snapshot_for_test(), before);
    }

    async fn wait_for_visible_peer(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        expected_peer: &str,
    ) -> CollaborationDiscoveryStatus {
        for _ in 0..30 {
            let status = service
                .refresh(store, profile, current_timestamp())
                .await
                .unwrap();
            if status
                .visible_people()
                .iter()
                .any(|peer| peer.display_name() == expected_peer)
            {
                return status;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for visible discovery peer");
    }

    async fn wait_for_transport_available(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
    ) -> CollaborationDiscoveryStatus {
        for _ in 0..30 {
            let status = service
                .refresh(store, profile, current_timestamp())
                .await
                .unwrap();
            if status.available() {
                return status;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let cached = service
            .state
            .lock()
            .unwrap()
            .get(profile.document().profile_did.as_str())
            .and_then(|state| state.current_advertisement.clone())
            .expect("discovery transport wait requires a current advertisement");
        let error = service
            .invoke_bootstrap(
                "query",
                serde_json::to_value(DiscoveryProviderQueryRequest {
                    op: "query".to_string(),
                    advertisement: encode_bytes(&cached.envelope_bytes),
                })
                .unwrap(),
            )
            .await
            .err()
            .map(|err| format!("{err:#}"))
            .unwrap_or_else(|| {
                "transport remained unavailable without a bootstrap error".to_string()
            });
        panic!("timed out waiting for discovery transport availability: {error}");
    }

    async fn wait_for_incoming_request(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        expected_display_name: &str,
    ) -> Vec<PendingIncomingContactRequest> {
        for _ in 0..30 {
            let requests = service
                .refresh(store, profile, current_timestamp())
                .await
                .unwrap()
                .incoming_requests()
                .to_vec();
            if requests
                .iter()
                .any(|request| request.display_name() == expected_display_name)
            {
                return requests;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for incoming discovery request");
    }

    async fn wait_for_contact_count(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        expected_count: usize,
    ) -> CollaborationContactStoreSnapshot {
        for _ in 0..30 {
            let _ = service
                .refresh(store, profile, current_timestamp())
                .await
                .unwrap();
            let snapshot = store.snapshot().unwrap();
            if snapshot.contacts().len() == expected_count {
                return snapshot;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for accepted discovery contacts");
    }

    async fn wait_for_removed_contact_count(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        expected_count: usize,
    ) -> CollaborationContactStoreSnapshot {
        for _ in 0..30 {
            let _ = service
                .refresh(store, profile, current_timestamp())
                .await
                .unwrap();
            let snapshot = store.snapshot().unwrap();
            if snapshot.removed().len() == expected_count {
                return snapshot;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for removed discovery contacts");
    }

    #[tokio::test]
    async fn discovery_relay_advertise_query_and_contact_decision_flow() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider: Arc<dyn Provider> = Arc::new(CollaborationDiscoveryRelayProvider::new(
            seed_profile.clone(),
        ));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));
        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let _ =
            wait_for_transport_available(&remote_service, remote_store.as_ref(), &remote_profile)
                .await;
        let refreshed = local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        assert_eq!(refreshed.visible_people().len(), 0);
        let enabled = local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        assert!(enabled.enabled());
        assert!(
            enabled.connecting(),
            "turning Discovery on reads as connecting until the first relay pass finishes"
        );
        let refreshed = wait_for_visible_peer(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        assert!(
            !refreshed.connecting(),
            "a finished relay pass ends connecting"
        );
        assert!(refreshed.available());
        assert_eq!(refreshed.visible_people().len(), 1);
        assert_eq!(refreshed.visible_people()[0].display_name(), "Remote");
        assert_eq!(refreshed.incoming_requests().len(), 0);

        local_service
            .send_contact_request(
                local_store.as_ref(),
                refreshed.visible_people()[0].advertisement_id(),
                &local_profile,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let remote_requests = wait_for_incoming_request(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        assert_eq!(remote_requests.len(), 1);
        assert_eq!(remote_requests[0].display_name(), "Local");
        remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                remote_requests[0].request_hash(),
                CollaborationContactDecision::Accepted,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        let local_contacts =
            wait_for_contact_count(&local_service, local_store.as_ref(), &local_profile, 1).await;
        let remote_contacts =
            wait_for_contact_count(&remote_service, remote_store.as_ref(), &remote_profile, 1)
                .await;
        assert_eq!(local_contacts.contacts().len(), 1);
        assert_eq!(remote_contacts.contacts().len(), 1);
        assert_eq!(
            local_contacts.contacts()[0].conversation_id(),
            remote_contacts.contacts()[0].conversation_id()
        );
        assert_eq!(local_contacts.contacts()[0].remote_display_name(), "Remote");
    }

    /// Refreshes until this Home's relationship with `remote_profile_did`
    /// becomes `expected`.
    async fn wait_for_relationship(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        remote_profile_did: &str,
        expected: CollaborationContactRelationship,
    ) {
        for _ in 0..30 {
            let now = current_timestamp();
            service.refresh(store, profile, now).await.unwrap();
            let relationship = store
                .read_only_snapshot()
                .unwrap()
                .relationship_with(remote_profile_did, now)
                .unwrap();
            if relationship == expected {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for relationship {expected:?}");
    }

    /// A seed whose Carrier node serves the Community relay, for Homes made
    /// with `discovery_service` and `vec![seed.ticket.clone()]`.
    struct ProfileRelaySeed {
        registry: Arc<ProviderRegistry>,
        _node: crate::carrier::CarrierNode,
        ticket: CollaborationBootstrapPeer,
        network: VerifiedCollaborationNetworkProfile,
    }

    impl ProfileRelaySeed {
        async fn start(root: &Path, trusted: &SigningKey) -> Self {
            let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
            let registry = Arc::new(ProviderRegistry::new());
            let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
            let node = start_carrier_node_with_registry(
                &seed_key,
                &seed_did,
                root.join("seed"),
                Some(Arc::downgrade(&registry)),
            )
            .await
            .unwrap();
            registry
                .set_carrier_invoker(Arc::new(
                    crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                        node.endpoint.clone(),
                    ),
                ))
                .await;
            registry
                .register_sub_provider(
                    "peer",
                    Arc::new(CarrierGossipProvider::new(node.gossip_state.clone())),
                )
                .await
                .unwrap();
            let ticket = ticket_from_peer_provider(&registry).await;
            let network = signed_profile(NETWORK, trusted, vec![ticket.clone()]);
            Self {
                registry,
                _node: node,
                ticket,
                network,
            }
        }

        /// A fresh in-memory relay, as after a seed (re)start.
        async fn restart_relay(&self) -> Arc<CollaborationDiscoveryRelayProvider> {
            let relay = Arc::new(CollaborationDiscoveryRelayProvider::new(
                self.network.clone(),
            ));
            crate::provider_claims::replace_builtin(
                &self.registry,
                "test",
                relay.clone() as Arc<dyn Provider>,
            )
            .await
            .unwrap();
            relay
        }
    }

    fn relay_decision_count(relay: &CollaborationDiscoveryRelayProvider) -> usize {
        relay
            .state
            .lock()
            .unwrap()
            .profile_decision_mailboxes
            .values()
            .map(Vec::len)
            .sum()
    }

    /// Refreshes until `done` holds, at most `passes` times; the passes used.
    async fn refresh_until(
        service: &CollaborationDiscoveryService,
        store: &CollaborationContactStore,
        profile: &VerifiedCollaborationProfileDocument,
        passes: usize,
        mut between: impl FnMut(),
        mut done: impl FnMut() -> bool,
    ) -> Option<usize> {
        for pass in 1..=passes {
            let _ = service.refresh(store, profile, current_timestamp()).await;
            if done() {
                return Some(pass);
            }
            between();
        }
        None
    }

    /// Every place for this Home's own listings is taken by a contact accepted
    /// from Public. Nobody can find this person then, and Public says so.
    #[tokio::test]
    async fn public_does_not_read_as_on_without_a_listing() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let _relay = seed.restart_relay().await;
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Bo", Some("bo"));
        let now = current_timestamp();
        for day in (1..=8).rev() {
            let at = now - day * 24 * 60 * 60;
            let listing = service
                .authority
                .prepare_advertisement(&profile, at)
                .unwrap();
            store.store_local_advertisement(&listing, at).unwrap();
            let listing = verify_collaboration_discovery_advertisement(
                &listing,
                &service.authority.profile,
                at,
            )
            .unwrap();
            let key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
            let request = CollaborationDiscoveryAuthority::new(
                SigningKey::from_bytes(&key.to_bytes()),
                service.authority.profile.clone(),
            )
            .prepare_contact_request(
                &listing,
                &verified_discovery_profile(&key, "Friend", Some("friend")),
                at,
            )
            .unwrap();
            store.record_incoming_contact_request(&request, at).unwrap();
            store
                .decide_incoming_contact_request(
                    &collaboration_message_envelope_sha256(&request),
                    at,
                    |request| {
                        service.authority.prepare_contact_decision_receipt(
                            request,
                            &profile,
                            CollaborationContactDecision::Accepted,
                            at,
                        )
                    },
                )
                .unwrap();
        }
        assert_eq!(store.snapshot().unwrap().contacts().len(), 8);

        let on = service
            .set_enabled(store.as_ref(), &profile, true, now)
            .await
            .unwrap();
        assert!(on.connecting());
        let refused = service
            .refresh(store.as_ref(), &profile, now)
            .await
            .unwrap_err();
        let status = service.local_status(store.as_ref(), &profile, now).unwrap();
        assert!(status.enabled());
        assert!(!status.connecting());
        assert!(!status.available());
        assert_eq!(refused.to_string(), "discovery listing is unavailable");
    }

    /// The Homes of Anna Harbour and Ben Quay, who know the same Community node.
    async fn two_homes(
        root: &Path,
        trusted: &SigningKey,
        seed: &ProfileRelaySeed,
        sealed: bool,
    ) -> [(VerifiedCollaborationProfileDocument, DiscoveryHome); 2] {
        let mut homes = Vec::new();
        for name in ["Anna Harbour", "Ben Quay"] {
            let root = root.join(name);
            let identity = durable_profile_identity(&root, name, None, current_timestamp());
            let home = discovery_service_with_identity(
                &root,
                trusted,
                &identity.device_key,
                vec![seed.ticket.clone()],
                &identity.principal_id,
                &identity.localhost_root,
                identity.profile.clone(),
            )
            .await;
            crate::sealed::tests::switch(&root, sealed);
            homes.push((identity.profile.clone(), home));
        }
        homes.try_into().ok().unwrap()
    }

    /// A Community node with the switch keeps letters, and serves Homes without
    /// it as before. Falsifiers, each alone: let `answers_readably` refuse the
    /// target `collaboration`, or answer questions for letters there too.
    #[tokio::test]
    async fn a_community_node_that_seals_still_serves_homes_that_do_not() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let _relay = seed.restart_relay().await;
        std::fs::create_dir_all(temp.path().join("seed")).unwrap();
        crate::sealed::tests::switch(&temp.path().join("seed"), true);
        let [(anna, (_, annas, anna_store, _a)), (ben, (_, bens, ben_store, _b))] =
            two_homes(temp.path(), &trusted, &seed, false).await;
        let now = current_timestamp;
        // Each is on the list, and sees the other there.
        bens.set_enabled(&ben_store, &ben, true, now())
            .await
            .unwrap();
        let _ = wait_for_transport_available(&bens, &ben_store, &ben).await;
        annas
            .set_enabled(&anna_store, &anna, true, now())
            .await
            .unwrap();
        wait_for_visible_peer(&annas, &anna_store, &anna, "Ben Quay").await;
        wait_for_visible_peer(&bens, &ben_store, &ben, "Anna Harbour").await;
        // Anna asks Ben by his ID, and gets his answer.
        let bens_did = &ben.document().profile_did;
        annas
            .send_profile_contact_request(&anna_store, bens_did, &[], &anna, now())
            .await
            .unwrap();
        annas.refresh(&anna_store, &anna, now()).await.unwrap();
        let asked = wait_for_incoming_request(&bens, &ben_store, &ben, "Anna Harbour").await;
        let accepted = CollaborationContactDecision::Accepted;
        bens.submit_contact_decision(&ben_store, &ben, asked[0].request_hash(), accepted, now())
            .await
            .unwrap();
        bens.refresh(&ben_store, &ben, now()).await.unwrap();
        let contacts = wait_for_contact_count(&annas, &anna_store, &anna, 1).await;
        assert_eq!(contacts.contacts()[0].remote_display_name(), "Ben Quay");
        // A question for letters that is not sealed is not answered.
        let requests = CollaborationDiscoveryMailboxKind::Requests;
        let poll = bens
            .authority
            .prepare_profile_mailbox_poll(&ben, requests, now());
        let question = serde_json::json!({
            "op": letterbox::TAKE, "poll": encode_bytes(&poll.unwrap()), "done": [],
        });
        let refused = bens.invoke_bootstrap(letterbox::TAKE, question).await;
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("sealed_only"), "{refused}");
    }

    /// Between two Homes that seal, a request by ID and its answer wait at the
    /// Community node as letters: the node learns for whom, and no name, no
    /// asking person and no answer. Falsifiers, each alone: send the request or
    /// the answer as before in `sync_profile_contacts`, or let `record_letter`
    /// count every letter as dealt with, or only those that were recorded, or
    /// look there only for the request that an answer names, or only at `now`.
    #[tokio::test]
    async fn a_request_and_its_answer_wait_at_the_community_node_as_letters() {
        use crate::sealed::tests::{holds, readable, switch};
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let relay = seed.restart_relay().await;
        std::fs::create_dir_all(temp.path().join("seed")).unwrap();
        switch(&temp.path().join("seed"), true);
        let [(anna, (_, annas, anna_store, _a)), (ben, (_, bens, ben_store, _b))] =
            two_homes(temp.path(), &trusted, &seed, true).await;
        let (anna_did, ben_did) = (&anna.document().profile_did, &ben.document().profile_did);
        let refresh = async |service: &CollaborationDiscoveryService,
                             store: &CollaborationContactStore,
                             profile: &VerifiedCollaborationProfileDocument| {
            let now = current_timestamp();
            service.refresh(store, profile, now).await.unwrap()
        };
        // What the node has for a person, as somebody reads it who has no key.
        let lies_there = |person: &str| {
            let letters = relay.letters.take(person, &[], current_timestamp());
            let state = relay.state.lock().unwrap();
            assert!(state.profile_requests.is_empty());
            assert!(state.profile_decision_mailboxes.is_empty());
            let bytes = serde_json::to_vec(&letters).unwrap();
            (letters.len(), readable(bytes))
        };

        let asked = annas
            .send_profile_contact_request(&anna_store, ben_did, &[], &anna, current_timestamp())
            .await
            .unwrap();
        assert_eq!(asked, ProfileContactRequestOutcome::Requested);
        refresh(&annas, &anna_store, &anna).await;
        let (letters, bytes) = lies_there(ben_did);
        assert_eq!(letters, 1);
        assert!(!holds(&bytes, "Anna Harbour") && !holds(&bytes, anna_did));
        // Ben's own signed question gets them, and only from his device.
        let now = current_timestamp();
        let requests = CollaborationDiscoveryMailboxKind::Requests;
        let poll = bens
            .authority
            .prepare_profile_mailbox_poll(&ben, requests, now);
        let question = serde_json::json!({
            "op": letterbox::TAKE, "poll": encode_bytes(&poll.unwrap()), "done": [],
        });
        let take = async |service: &CollaborationDiscoveryService| {
            service
                .invoke_bootstrap(letterbox::TAKE, question.clone())
                .await
        };
        assert!(take(&annas).await.is_err());
        assert_eq!(
            take(&bens).await.unwrap()["letters"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // Four letters that are no request and no answer lie beside it, and for
        // a while Ben's Home can write nothing down. Then the request stays.
        let nothing = letterbox::ContactLetter::Decision {
            receipt: b"{}".to_vec(),
            recipient_profile: b"{}".to_vec(),
        };
        let no_request = || letterbox::ContactLetter::Request(b"no request".to_vec());
        let mut for_anna = no_request().seal(anna_did, anna_did).unwrap();
        for_anna["to"] = serde_json::json!(ben_did);
        let mut without_words = no_request().seal(ben_did, ben_did).unwrap();
        let bens_key = crate::crypto::decode_did_key(ben_did).unwrap();
        let empty = crate::sealed::letter::seal(&bens_key, "contact", b"{}").unwrap();
        without_words["letter"] = serde_json::to_value(empty.0).unwrap();
        let bad = [
            no_request().seal(ben_did, ben_did).unwrap(),
            nothing.seal(ben_did, ben_did).unwrap(),
            for_anna,
            without_words,
        ];
        for (from, letter) in bad.into_iter().enumerate() {
            let letter = serde_json::from_value(letter).unwrap();
            relay
                .letters
                .leave(&format!("somebody {from}"), letter, now)
                .unwrap();
        }
        assert_eq!(lies_there(ben_did).0, 5);
        let may = |store: &CollaborationContactStore, mode| {
            let people = format!("{}/.AppData/ElastOS/People", store.localhost_root());
            let place = elastos_common::localhost::rooted_localhost_fs_path;
            let people = place(store.data_root(), &people).unwrap();
            std::fs::create_dir_all(&people).unwrap();
            std::fs::set_permissions(&people, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        may(&ben_store, 0o500);
        for _ in 0..2 {
            bens.take_letters(&ben_store, &ben, now).await.unwrap();
        }
        may(&ben_store, 0o700);
        // A request from a clock that is a little ahead waits for its time.
        let cleo = ProfileContactParty::new(&seed.network, "Cleo");
        for (ahead, stays) in [(45, true), (90, false)] {
            let request = letterbox::ContactLetter::Request(cleo.request_to(ben_did, now + ahead));
            let recorded = bens.record_letter(&ben_store, &request, now);
            assert_eq!(recorded.is_err(), stays, "{ahead}");
        }

        let status = refresh(&bens, &ben_store, &ben).await;
        assert_eq!(status.incoming_requests().len(), 1);
        let request = &status.incoming_requests()[0];
        assert_eq!(request.display_name(), "Anna Harbour");
        bens.submit_contact_decision(
            &ben_store,
            &ben,
            request.request_hash(),
            CollaborationContactDecision::Accepted,
            current_timestamp(),
        )
        .await
        .unwrap();
        refresh(&bens, &ben_store, &ben).await;
        // Ben's Home has dealt with all of them, so the node has let go of them.
        assert_eq!(lies_there(ben_did).0, 0);
        let (letters, bytes) = lies_there(anna_did);
        assert_eq!(letters, 1);
        assert!(!holds(&bytes, "Ben Quay") && !holds(&bytes, ben_did));

        // Beside Ben's answer: one that somebody changed, one with a Profile
        // that is none, and Ben's own from a clock that is ahead. Only what he
        // signed stays while Anna's Home cannot record it.
        let waiting = relay.letters.take(anna_did, &[], current_timestamp());
        let answer = letterbox::ContactLetter::open(&anna_store, &waiting[0].letter);
        let Ok(Some(letterbox::ContactLetter::Decision {
            receipt,
            recipient_profile,
        })) = answer
        else {
            panic!("this is no answer");
        };
        let now = current_timestamp();
        let own = anna_store.resendable_outgoing_profile_contact_requests(now);
        let own = &own.unwrap()[0];
        let own = verify_collaboration_profile_contact_request(own, &seed.network, now).unwrap();
        let decided = |ahead| {
            let accepted = CollaborationContactDecision::Accepted;
            let authority = &bens.authority;
            authority
                .prepare_profile_contact_decision_receipt(&own, &ben, accepted, now + ahead)
                .unwrap()
        };
        let changed = String::from_utf8(receipt.clone()).unwrap();
        let changed = changed.replace("\"accepted\"", "\"declined\"").into_bytes();
        assert_ne!(changed, receipt);
        may(&anna_store, 0o500);
        for (case, receipt, profile, stays) in [
            ("his answer", receipt.clone(), &recipient_profile, true),
            ("changed", changed, &recipient_profile, false),
            ("no Profile", receipt, &b"{}".to_vec(), false),
            ("a little ahead", decided(45), &recipient_profile, true),
            ("far ahead", decided(90), &recipient_profile, false),
        ] {
            let letter = letterbox::ContactLetter::Decision {
                receipt,
                recipient_profile: profile.clone(),
            };
            let recorded = annas.record_letter(&anna_store, &letter, now);
            assert_eq!(recorded.is_err(), stays, "{case}");
        }
        may(&anna_store, 0o700);

        refresh(&annas, &anna_store, &anna).await;
        let contacts = anna_store.snapshot().unwrap();
        assert_eq!(contacts.contacts().len(), 1);
        assert_eq!(contacts.contacts()[0].remote_display_name(), "Ben Quay");
        assert_eq!(ben_store.snapshot().unwrap().contacts().len(), 1);

        // A node without the switch gets nothing instead, and the request
        // waits in Anna's Home.
        switch(&temp.path().join("seed"), false);
        let other = ProfileContactParty::new(&seed.network, "Cleo");
        annas
            .send_profile_contact_request(
                &anna_store,
                &other.did(),
                &[],
                &anna,
                current_timestamp(),
            )
            .await
            .unwrap();
        let now = current_timestamp();
        let _ = annas.refresh(&anna_store, &anna, now).await;
        assert_eq!(lies_there(&other.did()).0, 0);
        let waiting = anna_store.resendable_outgoing_profile_contact_requests(now);
        assert_eq!(waiting.unwrap().len(), 1);
    }

    /// Six answers decided at once all reach the relay within two passes
    /// (four per pass), leave the outbox once accepted, and are sent again
    /// within two passes after the relay restarts.
    #[tokio::test]
    async fn profile_answers_rotate_leave_the_outbox_and_return_after_a_relay_restart() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let relay = seed.restart_relay().await;
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Bo", Some("bo"));
        let did = profile.document().profile_did.clone();
        const ASKERS: usize = 6;
        for index in 0..ASKERS {
            let asker = ProfileContactParty::new(&seed.network, &format!("Asker {index}"));
            relay
                .send_raw(&profile_send(
                    &asker.request_to(&did, current_timestamp()),
                    &asker.device_did(),
                ))
                .await
                .unwrap();
        }
        let status = service
            .refresh(&store, &profile, current_timestamp())
            .await
            .unwrap();
        assert_eq!(status.incoming_requests().len(), ASKERS);
        for request in status.incoming_requests() {
            service
                .submit_contact_decision(
                    &store,
                    &profile,
                    request.request_hash(),
                    CollaborationContactDecision::Accepted,
                    current_timestamp(),
                )
                .await
                .unwrap();
        }
        let bound = ASKERS.div_ceil(MAX_DISCOVERY_OUTBOX_SENDS_PER_SYNC);
        let passes = refresh_until(
            &service,
            &store,
            &profile,
            bound,
            || {},
            || relay_decision_count(&relay) == ASKERS,
        )
        .await;
        assert!(passes.is_some(), "not every answer reached the relay");

        // Accepted answers leave the outbox: a pass sends none of them again.
        relay
            .state
            .lock()
            .unwrap()
            .profile_decision_mailboxes
            .clear();
        service
            .refresh(&store, &profile, current_timestamp())
            .await
            .unwrap();
        assert_eq!(relay_decision_count(&relay), 0);

        // A restarted relay has a new epoch, and every answer comes back.
        let relay = seed.restart_relay().await;
        let passes = refresh_until(
            &service,
            &store,
            &profile,
            bound,
            || {},
            || relay_decision_count(&relay) == ASKERS,
        )
        .await;
        assert!(
            passes.is_some(),
            "the restarted relay did not get every answer"
        );
    }

    /// Six requests by DID queued at once all reach the relay, one per pass
    /// as its device interval allows, instead of the oldest few forever.
    #[tokio::test]
    async fn profile_requests_rotate_until_each_reaches_the_relay() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let relay = seed.restart_relay().await;
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Alma", Some("alma"));
        const REQUESTS: usize = 6;
        for _ in 0..REQUESTS {
            let recipient = ProfileContactParty::new(&seed.network, "Recipient");
            assert_eq!(
                service
                    .send_profile_contact_request(
                        &store,
                        &recipient.did(),
                        &[],
                        &profile,
                        current_timestamp()
                    )
                    .await
                    .unwrap(),
                ProfileContactRequestOutcome::Requested
            );
        }
        let relayed = || relay.state.lock().unwrap().profile_requests.len();
        // Each pass is as if the device interval had passed since the last.
        let passes = refresh_until(
            &service,
            &store,
            &profile,
            REQUESTS,
            || relay.state.lock().unwrap().profile_request_sent_at.clear(),
            || relayed() == REQUESTS,
        )
        .await;
        assert_eq!(
            passes,
            Some(REQUESTS),
            "{} of {REQUESTS} relayed",
            relayed()
        );

        // Delivered requests leave the outbox until the relay restarts.
        relay.state.lock().unwrap().profile_requests.clear();
        relay.state.lock().unwrap().profile_request_sent_at.clear();
        service
            .refresh(&store, &profile, current_timestamp())
            .await
            .unwrap();
        assert_eq!(relayed(), 0);
    }

    /// A Community node whose v1 Discovery ops work while it refuses the
    /// next `refusals` Profile-contact ops: `usize::MAX` is a node older than
    /// 0.8.0, a small number a passing failure.
    struct OlderCommunityNode(CollaborationDiscoveryRelayProvider, AtomicUsize);

    impl OlderCommunityNode {
        fn refusing(network: &VerifiedCollaborationNetworkProfile, refusals: usize) -> Self {
            Self(
                CollaborationDiscoveryRelayProvider::new(network.clone()),
                AtomicUsize::new(refusals),
            )
        }
    }

    #[async_trait]
    impl Provider for OlderCommunityNode {
        async fn handle(
            &self,
            request: elastos_runtime::provider::ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            self.0.handle(request).await
        }

        fn schemes(&self) -> Vec<&'static str> {
            self.0.schemes()
        }

        fn name(&self) -> &'static str {
            self.0.name()
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            match request["op"].as_str() {
                Some(
                    PROFILE_CONTACT_SEND_OP | PROFILE_CONTACT_POLL_OP | PROFILE_CONTACT_DECISION_OP,
                ) if self
                    .1
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                        left.checked_sub(1)
                    })
                    .is_ok() =>
                {
                    Err(ProviderError::Provider(
                        UNSUPPORTED_RELAY_OPERATION.to_string(),
                    ))
                }
                _ => self.0.send_raw(request).await,
            }
        }
    }

    /// The Community node, which counts the reads of mailboxes by DID.
    struct CountedNode(CollaborationDiscoveryRelayProvider, AtomicUsize);

    #[async_trait]
    impl Provider for CountedNode {
        async fn handle(
            &self,
            request: elastos_runtime::provider::ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            self.0.handle(request).await
        }

        fn schemes(&self) -> Vec<&'static str> {
            self.0.schemes()
        }

        fn name(&self) -> &'static str {
            self.0.name()
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            if request["op"] == PROFILE_CONTACT_POLL_OP {
                self.1.fetch_add(1, Ordering::SeqCst);
            }
            self.0.send_raw(request).await
        }
    }

    /// An answer can only come to a question. A Home that asked nobody reads
    /// one mailbox each pass, and one that waits reads both, also after its
    /// question expired: the answer may have been given before.
    #[tokio::test]
    async fn the_mailbox_of_answers_is_read_only_while_a_question_waits() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let node = Arc::new(CountedNode(
            CollaborationDiscoveryRelayProvider::new(seed.network.clone()),
            AtomicUsize::new(0),
        ));
        let provider = node.clone() as Arc<dyn Provider>;
        crate::provider_claims::replace_builtin(&seed.registry, "test", provider)
            .await
            .unwrap();
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Alma", Some("alma"));
        let now = current_timestamp();
        let pass = async || {
            service
                .sync_profile_contacts(&store, &profile, now)
                .await
                .unwrap();
            node.1.swap(0, Ordering::SeqCst)
        };
        assert_eq!(pass().await, 1);
        let recipient = ProfileContactParty::new(&seed.network, "Bo").did();
        service
            .send_profile_contact_request(&store, &recipient, &[], &profile, now)
            .await
            .unwrap();
        assert_eq!(pass().await, 2);
        assert_eq!(pass().await, 2);
        let years_later = now + 100_000_000;
        let waiting = |at| store.waiting_outgoing_profile_request_count(at).unwrap();
        assert_eq!((waiting(years_later), waiting(0)), (0, 1));
    }

    /// Behind a Community node older than 0.8.0, the first request by DID is
    /// refused before anything is queued, with the text that says why; once
    /// the node answers the operations, requests go out.
    #[tokio::test]
    async fn older_community_node_refuses_the_first_request_by_did_before_queueing() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        crate::provider_claims::replace_builtin(
            &seed.registry,
            "test",
            Arc::new(OlderCommunityNode::refusing(&seed.network, usize::MAX)) as Arc<dyn Provider>,
        )
        .await
        .unwrap();
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Alma", Some("alma"));
        let recipient = ProfileContactParty::new(&seed.network, "Bo").did();

        service
            .check_profile_relay_support(&store, &profile, current_timestamp())
            .await;
        let err = service
            .send_profile_contact_request(&store, &recipient, &[], &profile, current_timestamp())
            .await
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<ProfileContactRequestRefusal>(),
            Some(&ProfileContactRequestRefusal::Undeliverable)
        );
        assert_eq!(
            err.to_string(),
            "They may be on an older version. Ask them to update, or turn on Public in People on both Homes."
        );
        assert_eq!(
            store
                .waiting_outgoing_profile_request_count(current_timestamp())
                .unwrap(),
            0
        );

        // The node is upgraded; the next pass hears it and requests go out.
        seed.restart_relay().await;
        service
            .refresh(&store, &profile, current_timestamp())
            .await
            .unwrap();
        assert!(!service.profile_contact_delivery_unavailable());
        assert_eq!(
            service
                .send_profile_contact_request(
                    &store,
                    &recipient,
                    &[],
                    &profile,
                    current_timestamp()
                )
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );
    }

    /// One failed read of this Profile's mailbox while the node answers v1
    /// Discovery may be passing: the first request is queued, not refused,
    /// and a node refusing twice in a row on two passes is then refused.
    #[tokio::test]
    async fn one_failed_mailbox_read_does_not_mark_a_current_node_older() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        crate::provider_claims::replace_builtin(
            &seed.registry,
            "test",
            Arc::new(OlderCommunityNode::refusing(&seed.network, 1)) as Arc<dyn Provider>,
        )
        .await
        .unwrap();
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Alma", Some("alma"));
        let recipient = ProfileContactParty::new(&seed.network, "Bo").did();
        service
            .check_profile_relay_support(&store, &profile, current_timestamp())
            .await;
        assert!(!service.profile_contact_delivery_unavailable());
        assert_eq!(
            service
                .send_profile_contact_request(
                    &store,
                    &recipient,
                    &[],
                    &profile,
                    current_timestamp()
                )
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );

        // The node now refuses for good: one pass is not enough, two are.
        crate::provider_claims::replace_builtin(
            &seed.registry,
            "test",
            Arc::new(OlderCommunityNode::refusing(&seed.network, usize::MAX)) as Arc<dyn Provider>,
        )
        .await
        .unwrap();
        let _ = service.refresh(&store, &profile, current_timestamp()).await;
        assert!(!service.profile_contact_delivery_unavailable());
        let _ = service.refresh(&store, &profile, current_timestamp()).await;
        assert!(service.profile_contact_delivery_unavailable());
    }

    /// One failed read in each of two passes, with a read that works between
    /// them, is not an older node, also when no question waits and the mailbox
    /// of answers is otherwise not read.
    #[tokio::test]
    async fn failed_reads_with_a_good_one_between_do_not_mark_a_current_node_older() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let node = Arc::new(OlderCommunityNode::refusing(&seed.network, 0));
        let provider = node.clone() as Arc<dyn Provider>;
        crate::provider_claims::replace_builtin(&seed.registry, "test", provider)
            .await
            .unwrap();
        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("home"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let profile = service_profile(&service, "Alma", Some("alma"));
        for pass in 0..3 {
            node.1.store(1, Ordering::SeqCst);
            let passed = service
                .sync_profile_contacts(&store, &profile, current_timestamp())
                .await;
            assert!(passed.is_err(), "pass {pass} had no failed read");
            assert!(
                !service.profile_contact_delivery_unavailable(),
                "pass {pass} took a current node for an older one"
            );
        }
    }

    /// Another Home's device DID — a contact's, or a Community member's
    /// seen in presence — is refused like this Home's own, and nothing is
    /// queued; an unknown did:key is still asked.
    #[tokio::test]
    async fn profile_request_refuses_another_known_homes_device_did() {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let contact_device = pair.store_a.snapshot().unwrap().contacts()[0]
            .remote_presence_device_did()
            .to_string();
        assert_ne!(contact_device, pair.profile_b.document().profile_did);
        let seen_device = crate::crypto::encode_signing_key_did(&SigningKey::from_bytes(
            &generate_keypair().0.to_bytes(),
        ));
        let seen = vec![seen_device.clone()];
        for device in [contact_device, seen_device] {
            let err = pair
                .service_a
                .send_profile_contact_request(
                    &pair.store_a,
                    &device,
                    &seen,
                    &pair.profile_a,
                    current_timestamp(),
                )
                .await
                .unwrap_err();
            assert_eq!(
                err.downcast_ref::<ProfileContactRequestRefusal>(),
                Some(&ProfileContactRequestRefusal::OtherHomeDeviceId)
            );
            assert_eq!(
                err.to_string(),
                "That's the ID of their device. Use the ID shown in their People."
            );
        }
        let now = current_timestamp();
        assert_eq!(
            pair.store_a
                .waiting_outgoing_profile_request_count(now)
                .unwrap(),
            0
        );

        let unknown = crate::crypto::encode_signing_key_did(&SigningKey::from_bytes(
            &generate_keypair().0.to_bytes(),
        ));
        assert_eq!(
            pair.service_a
                .send_profile_contact_request(&pair.store_a, &unknown, &seen, &pair.profile_a, now)
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );
        assert_eq!(
            pair.store_a
                .waiting_outgoing_profile_request_count(now)
                .unwrap(),
            1
        );
    }

    /// A Profile that merely declares another person's Profile DID among its
    /// devices, in a request this Home holds, does not make that DID a
    /// device: the victim is still asked. The device that signed the request
    /// is refused.
    #[tokio::test]
    async fn profile_request_ignores_a_did_another_profile_only_declares() {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let network = pair.service_a.network_profile();
        let victim = ProfileContactParty::new(&network, "Victim").did();
        let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_did = crate::crypto::encode_signing_key_did(&device);
        let griefer = ProfileContactParty::with(
            &network,
            SigningKey::from_bytes(&device.to_bytes()),
            signed_profile_document_for_test(
                &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
                "Griefer",
                None,
                1,
                None,
                1,
                vec![device_did.clone(), victim.clone()],
            )
            .unwrap(),
        );
        let now = current_timestamp();
        pair.store_a
            .record_incoming_profile_contact_request(
                &griefer.request_to(&pair.profile_a.document().profile_did, now),
                now,
            )
            .unwrap();

        assert_eq!(
            pair.service_a
                .send_profile_contact_request(&pair.store_a, &victim, &[], &pair.profile_a, now)
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );
        let err = pair
            .service_a
            .send_profile_contact_request(&pair.store_a, &device_did, &[], &pair.profile_a, now)
            .await
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<ProfileContactRequestRefusal>(),
            Some(&ProfileContactRequestRefusal::OtherHomeDeviceId)
        );
    }

    /// The box journey: Alma removes Bruno, asks him again, then pastes the
    /// device DID his System > About shows (the device his Home signs with).
    /// No contact or presence names it any more, but his signatures on their
    /// earlier chain do, so it is refused and nothing is queued.
    #[tokio::test]
    async fn profile_request_refuses_a_removed_contacts_device_did() {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let bruno_device = crate::crypto::encode_signing_key_did(&pair.key_b);
        assert_eq!(pair.service_b.authority.local_device_did(), bruno_device);
        assert!(pair.profile_b.authorizes_endpoint(&bruno_device));
        let bruno = pair.profile_b.document().profile_did.clone();
        pair.service_a
            .remove_contact(&pair.store_a, &pair.profile_a, &bruno, current_timestamp())
            .await
            .unwrap();
        assert!(pair.store_a.snapshot().unwrap().contacts().is_empty());
        assert_eq!(
            pair.service_a
                .send_profile_contact_request(
                    &pair.store_a,
                    &bruno,
                    &[],
                    &pair.profile_a,
                    current_timestamp()
                )
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );
        let waiting = pair
            .store_a
            .waiting_outgoing_profile_request_count(current_timestamp())
            .unwrap();

        let err = pair
            .service_a
            .send_profile_contact_request(
                &pair.store_a,
                &bruno_device,
                &[],
                &pair.profile_a,
                current_timestamp(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<ProfileContactRequestRefusal>(),
            Some(&ProfileContactRequestRefusal::OtherHomeDeviceId)
        );
        assert_eq!(
            pair.store_a
                .waiting_outgoing_profile_request_count(current_timestamp())
                .unwrap(),
            waiting
        );
    }

    /// Two Homes with Discovery off add each other by Profile DID through
    /// the Community relay: a Decline cools the requester down but not the
    /// decliner, whose reverse request is accepted. The relay restarts twice,
    /// once with a request and once with a decision in flight.
    #[tokio::test]
    async fn contact_by_profile_did_with_discovery_off_declines_cools_down_and_reverses() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let relay = seed.restart_relay().await;

        let (_a_registry, a_service, a_store, _a_node) = discovery_service(
            &temp.path().join("a"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let (_b_registry, b_service, b_store, _b_node) = discovery_service(
            &temp.path().join("b"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed.ticket.clone()],
        )
        .await;
        let a_profile = service_profile(&a_service, "Alma", Some("alma"));
        let b_profile = service_profile(&b_service, "Bo", Some("bo"));
        let a_did = a_profile.document().profile_did.clone();
        let b_did = b_profile.document().profile_did.clone();
        assert!(!a_store.discovery_enabled().unwrap());
        assert!(!b_store.discovery_enabled().unwrap());

        // Alma asks Bo by DID; the relay restarts before Bo reads it, and
        // Alma's outbox delivers it again.
        assert_eq!(
            a_service
                .send_profile_contact_request(
                    &a_store,
                    &b_did,
                    &[],
                    &a_profile,
                    current_timestamp()
                )
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );
        a_service
            .refresh(&a_store, &a_profile, current_timestamp())
            .await
            .unwrap();
        assert_eq!(
            relay
                .state
                .lock()
                .unwrap()
                .profile_request_mailboxes
                .get(&b_did)
                .map(Vec::len),
            Some(1)
        );
        let relay = seed.restart_relay().await;
        a_service
            .refresh(&a_store, &a_profile, current_timestamp())
            .await
            .unwrap();
        let requests = wait_for_incoming_request(&b_service, &b_store, &b_profile, "Alma").await;
        assert_eq!(requests.len(), 1);

        // Bo declines; both sides see Declined.
        b_service
            .submit_contact_decision(
                &b_store,
                &b_profile,
                requests[0].request_hash(),
                CollaborationContactDecision::Declined,
                current_timestamp(),
            )
            .await
            .unwrap();
        wait_for_relationship(
            &b_service,
            &b_store,
            &b_profile,
            &a_did,
            CollaborationContactRelationship::Declined,
        )
        .await;
        wait_for_relationship(
            &a_service,
            &a_store,
            &a_profile,
            &b_did,
            CollaborationContactRelationship::Declined,
        )
        .await;

        // Alma may ask again, and the relay delivers it once the device
        // interval passes, but Bo's Home drops it during the cool-down.
        assert_eq!(
            a_service
                .send_profile_contact_request(
                    &a_store,
                    &b_did,
                    &[],
                    &a_profile,
                    current_timestamp()
                )
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );
        let again = a_store
            .outgoing_pending_requests(current_timestamp())
            .unwrap()
            .into_iter()
            .find(|request| request.addressed_by_did && request.recipient_profile_did == b_did)
            .unwrap()
            .request_hash;
        let mut delivered = false;
        for _ in 0..100 {
            a_service
                .refresh(&a_store, &a_profile, current_timestamp())
                .await
                .unwrap();
            delivered = relay
                .state
                .lock()
                .unwrap()
                .profile_request_mailboxes
                .get(&b_did)
                .is_some_and(|mailbox| mailbox.contains(&again));
            if delivered {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert!(delivered, "the relay never received the second request");
        let status = b_service
            .refresh(&b_store, &b_profile, current_timestamp())
            .await
            .unwrap();
        assert!(status.incoming_requests().is_empty());
        let now = current_timestamp();
        assert_eq!(
            b_store
                .read_only_snapshot()
                .unwrap()
                .relationship_with(&a_did, now)
                .unwrap(),
            CollaborationContactRelationship::Declined
        );
        assert_eq!(
            a_store
                .read_only_snapshot()
                .unwrap()
                .relationship_with(&b_did, now)
                .unwrap(),
            CollaborationContactRelationship::Requested
        );

        // The decliner is not cooled down: Bo asks Alma, Alma accepts, and
        // the relay restarts while that decision waits in Alma's outbox.
        assert_eq!(
            b_service
                .send_profile_contact_request(
                    &b_store,
                    &a_did,
                    &[],
                    &b_profile,
                    current_timestamp()
                )
                .await
                .unwrap(),
            ProfileContactRequestOutcome::Requested
        );
        b_service
            .refresh(&b_store, &b_profile, current_timestamp())
            .await
            .unwrap();
        let requests = wait_for_incoming_request(&a_service, &a_store, &a_profile, "Bo").await;
        assert_eq!(requests.len(), 1);
        a_service
            .submit_contact_decision(
                &a_store,
                &a_profile,
                requests[0].request_hash(),
                CollaborationContactDecision::Accepted,
                current_timestamp(),
            )
            .await
            .unwrap();
        let relay = seed.restart_relay().await;
        a_service
            .refresh(&a_store, &a_profile, current_timestamp())
            .await
            .unwrap();
        let b_contacts = wait_for_contact_count(&b_service, &b_store, &b_profile, 1).await;
        let a_contacts = a_store.snapshot().unwrap();
        assert_eq!(a_contacts.contacts().len(), 1);
        assert_eq!(
            a_contacts.contacts()[0].conversation_id(),
            b_contacts.contacts()[0].conversation_id()
        );
        assert_eq!(a_contacts.contacts()[0].remote_display_name(), "Bo");
        assert_eq!(b_contacts.contacts()[0].remote_display_name(), "Alma");

        // Discovery stayed off throughout: nobody was ever listed.
        assert!(!a_store.discovery_enabled().unwrap());
        assert!(!b_store.discovery_enabled().unwrap());
        let state = relay.state.lock().unwrap();
        assert!(state.advertisements.is_empty());
        assert!(state.requests.is_empty());
    }

    #[tokio::test]
    async fn bilateral_removal_can_readd_the_same_profile_contact_with_one_stable_conversation() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider: Arc<dyn Provider> = Arc::new(CollaborationDiscoveryRelayProvider::new(
            seed_profile.clone(),
        ));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let _ =
            wait_for_transport_available(&remote_service, remote_store.as_ref(), &remote_profile)
                .await;
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let refreshed = wait_for_visible_peer(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        let advertisement_id = refreshed.visible_people()[0].advertisement_id().to_string();
        local_service
            .send_contact_request(
                local_store.as_ref(),
                &advertisement_id,
                &local_profile,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let remote_requests = wait_for_incoming_request(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                remote_requests[0].request_hash(),
                CollaborationContactDecision::Accepted,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();

        let local_contacts =
            wait_for_contact_count(&local_service, local_store.as_ref(), &local_profile, 1).await;
        let remote_contacts =
            wait_for_contact_count(&remote_service, remote_store.as_ref(), &remote_profile, 1)
                .await;
        let conversation_id = local_contacts.contacts()[0].conversation_id().to_string();
        assert_eq!(
            conversation_id,
            remote_contacts.contacts()[0].conversation_id()
        );

        remote_service
            .remove_contact(
                remote_store.as_ref(),
                &remote_profile,
                local_profile.document().profile_did.as_str(),
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .remove_contact(
                local_store.as_ref(),
                &local_profile,
                remote_profile.document().profile_did.as_str(),
                current_timestamp(),
            )
            .await
            .unwrap();

        let local_removed =
            wait_for_removed_contact_count(&local_service, local_store.as_ref(), &local_profile, 1)
                .await;
        let remote_removed = wait_for_removed_contact_count(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            1,
        )
        .await;
        assert!(local_removed.contacts().is_empty());
        assert!(remote_removed.contacts().is_empty());
        assert_eq!(
            local_removed.removed()[0].conversation_id(),
            conversation_id
        );
        assert_eq!(
            remote_removed.removed()[0].conversation_id(),
            conversation_id
        );

        let refreshed = wait_for_visible_peer(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        let readd_advertisement_id = refreshed.visible_people()[0].advertisement_id().to_string();
        remote_service
            .send_contact_request(
                remote_store.as_ref(),
                &readd_advertisement_id,
                &remote_profile,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        let local_requests = wait_for_incoming_request(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        local_service
            .submit_contact_decision(
                local_store.as_ref(),
                &local_profile,
                local_requests[0].request_hash(),
                CollaborationContactDecision::Accepted,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();

        let local_contacts =
            wait_for_contact_count(&local_service, local_store.as_ref(), &local_profile, 1).await;
        let remote_contacts =
            wait_for_contact_count(&remote_service, remote_store.as_ref(), &remote_profile, 1)
                .await;
        assert!(local_contacts.removed().is_empty());
        assert!(remote_contacts.removed().is_empty());
        assert_eq!(
            local_contacts.contacts()[0].conversation_id(),
            conversation_id
        );
        assert_eq!(
            remote_contacts.contacts()[0].conversation_id(),
            conversation_id
        );
    }

    #[tokio::test]
    async fn person_requested_discovery_wake_clears_backoff() {
        let temp = tempfile::tempdir().unwrap();
        let pair = durable_profile_peer_pair(temp.path()).await;
        let root_a = temp.path().join("a");
        let now = crate::auth::now_ts();
        let grant_a =
            store_home_session_grant_for_test(&root_a, &pair.identity_a, "alice-home", now);
        pair.service_a
            .register_sync_context(
                pair.store_a.clone(),
                pair.identity_a.profile.clone(),
                &grant_a.session_id,
                Some(&pair.identity_a.proof_binding_id),
                &grant_a.grant_id,
                now,
            )
            .unwrap();
        let backed_off_until = now + DISCOVERY_SYNC_MAX_BACKOFF_SECS;
        let set_backoff = || {
            for context in pair.service_a.sync_contexts.lock().unwrap().values_mut() {
                context.discovery_failures = 4;
                context.discovery_next_wake_at = backed_off_until;
            }
        };
        let discovery_schedule = || {
            pair.service_a
                .sync_contexts
                .lock()
                .unwrap()
                .values()
                .map(|context| (context.discovery_failures, context.discovery_next_wake_at))
                .collect::<Vec<_>>()
        };

        set_backoff();
        assert!(pair
            .service_a
            .wake_registered_sync_if_present(
                pair.store_a.as_ref(),
                &pair.identity_a.profile,
                now + 1
            )
            .unwrap());
        assert_eq!(
            discovery_schedule(),
            vec![(4, backed_off_until)],
            "a background wake keeps the failure backoff"
        );

        pair.service_a
            .wake_registered_discovery_now(pair.store_a.as_ref(), &pair.identity_a.profile, now + 1)
            .unwrap();
        assert_eq!(
            discovery_schedule(),
            vec![(0, now + 1)],
            "a person's Refresh or Turn On retries Discovery at once"
        );
    }

    #[tokio::test]
    async fn unilateral_contact_removal_propagates_after_sync_wake() {
        let temp = tempfile::tempdir().unwrap();
        let pair = durable_profile_peer_pair(temp.path()).await;
        let root_a = temp.path().join("a");
        let root_b = temp.path().join("b");
        let now = crate::auth::now_ts();
        let grant_a =
            store_home_session_grant_for_test(&root_a, &pair.identity_a, "alice-home", now);
        let grant_b = store_home_session_grant_for_test(&root_b, &pair.identity_b, "bob-home", now);
        pair.service_a
            .register_sync_context(
                pair.store_a.clone(),
                pair.identity_a.profile.clone(),
                &grant_a.session_id,
                Some(&pair.identity_a.proof_binding_id),
                &grant_a.grant_id,
                now,
            )
            .unwrap();
        pair.service_b
            .register_sync_context(
                pair.store_b.clone(),
                pair.identity_b.profile.clone(),
                &grant_b.session_id,
                Some(&pair.identity_b.proof_binding_id),
                &grant_b.grant_id,
                now,
            )
            .unwrap();

        pair.service_b
            .remove_contact(
                pair.store_b.as_ref(),
                &pair.identity_b.profile,
                pair.identity_a.profile.document().profile_did.as_str(),
                now,
            )
            .await
            .unwrap();
        pair.service_b
            .wake_registered_sync(pair.store_b.as_ref(), &pair.identity_b.profile, now)
            .unwrap();

        for offset in 0..30 {
            pair.service_b
                .sync_registered_contexts_once(now + offset)
                .await;
            let local_snapshot = pair.store_a.snapshot().unwrap();
            if local_snapshot.removed().len() == 1 {
                assert!(local_snapshot.contacts().is_empty());
                assert_eq!(
                    local_snapshot.removed()[0].remote_profile_did(),
                    pair.identity_b.profile.document().profile_did
                );
                assert_eq!(
                    local_snapshot.removed()[0].conversation_id(),
                    pair.conversation_id
                );
                let remote_snapshot = pair.store_b.snapshot().unwrap();
                assert!(remote_snapshot.contacts().is_empty());
                assert_eq!(remote_snapshot.removed().len(), 1);
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for unilateral contact removal propagation");
    }

    #[tokio::test]
    async fn unilateral_contact_removal_still_propagates_after_profile_rename() {
        let temp = tempfile::tempdir().unwrap();
        let pair = durable_profile_peer_pair(temp.path()).await;
        let root_a = temp.path().join("a");
        let root_b = temp.path().join("b");
        let now = crate::auth::now_ts();
        let grant_a =
            store_home_session_grant_for_test(&root_a, &pair.identity_a, "alice-home", now);
        let grant_b = store_home_session_grant_for_test(&root_b, &pair.identity_b, "bob-home", now);
        pair.service_a
            .register_sync_context(
                pair.store_a.clone(),
                pair.identity_a.profile.clone(),
                &grant_a.session_id,
                Some(&pair.identity_a.proof_binding_id),
                &grant_a.grant_id,
                now,
            )
            .unwrap();
        pair.service_b
            .register_sync_context(
                pair.store_b.clone(),
                pair.identity_b.profile.clone(),
                &grant_b.session_id,
                Some(&pair.identity_b.proof_binding_id),
                &grant_b.grant_id,
                now,
            )
            .unwrap();

        let renamed_profile = crate::collaboration_profile_authority::update_profile_authority(
            &root_a,
            &pair.identity_a.principal_id,
            &pair.identity_a.localhost_root,
            &pair.identity_a.proof_binding_id,
            "Alice Renamed",
            Some("alice"),
            now + 1,
        )
        .unwrap();
        pair.service_a
            .register_sync_context(
                pair.store_a.clone(),
                renamed_profile.clone(),
                &grant_a.session_id,
                Some(&pair.identity_a.proof_binding_id),
                &grant_a.grant_id,
                now + 1,
            )
            .unwrap();

        for offset in 0..30 {
            pair.service_a
                .sync_registered_contexts_once(now + offset)
                .await;
            pair.service_b
                .sync_registered_contexts_once(now + offset)
                .await;
            let remote_snapshot = pair.store_b.snapshot().unwrap();
            let renamed = remote_snapshot
                .contacts()
                .iter()
                .any(|contact| contact.remote_display_name() == "Alice Renamed");
            if renamed {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let remote_snapshot = pair.store_b.snapshot().unwrap();
        assert!(
            remote_snapshot
                .contacts()
                .iter()
                .any(|contact| contact.remote_display_name() == "Alice Renamed"),
            "timed out waiting for rename propagation before removal"
        );

        pair.service_b
            .remove_contact(
                pair.store_b.as_ref(),
                &pair.identity_b.profile,
                renamed_profile.document().profile_did.as_str(),
                now + 2,
            )
            .await
            .unwrap();
        pair.service_b
            .wake_registered_sync(pair.store_b.as_ref(), &pair.identity_b.profile, now + 2)
            .unwrap();

        for offset in 0..30 {
            pair.service_b
                .sync_registered_contexts_once(now + 2 + offset)
                .await;
            pair.service_a
                .sync_registered_contexts_once(now + 2 + offset)
                .await;
            let local_snapshot = pair.store_a.snapshot().unwrap();
            if local_snapshot.removed().len() == 1 {
                assert!(local_snapshot.contacts().is_empty());
                assert_eq!(
                    local_snapshot.removed()[0].remote_profile_did(),
                    pair.identity_b.profile.document().profile_did
                );
                assert_eq!(
                    local_snapshot.removed()[0].conversation_id(),
                    pair.conversation_id
                );
                let remote_snapshot = pair.store_b.snapshot().unwrap();
                assert!(remote_snapshot.contacts().is_empty());
                assert_eq!(remote_snapshot.removed().len(), 1);
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for unilateral contact removal after rename propagation");
    }

    #[tokio::test]
    async fn contact_decision_verifies_against_request_bound_advertisement_after_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile_v1 = service_profile(&remote_service, "Remote", Some("remote"));

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile_v1,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(
                remote_store.as_ref(),
                &remote_profile_v1,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let refreshed = wait_for_visible_peer(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        let advertisement_id = refreshed.visible_people()[0].advertisement_id().to_string();

        local_service
            .send_contact_request(
                local_store.as_ref(),
                &advertisement_id,
                &local_profile,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let remote_requests = wait_for_incoming_request(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile_v1,
            "Local",
        )
        .await;
        let request_hash = remote_requests[0].request_hash().to_string();

        let remote_profile_v2 = verified_discovery_profile_with(
            &discovery_profile_signing_key(device_key(&remote_service)),
            device_key(&remote_service),
            "Remote Renamed",
            Some("remote-renamed"),
            2,
            Some(&profile_hash(&remote_profile_v1)),
            remote_profile_v1.document().updated_at + 1,
        );
        let replacement_now = current_timestamp().saturating_add(1);
        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile_v2,
                true,
                replacement_now,
            )
            .await
            .unwrap();
        remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile_v2,
                &request_hash,
                CollaborationContactDecision::Accepted,
                replacement_now,
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile_v2, replacement_now)
            .await
            .unwrap();

        let local_contacts =
            wait_for_contact_count(&local_service, local_store.as_ref(), &local_profile, 1).await;
        let remote_contacts = wait_for_contact_count(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile_v2,
            1,
        )
        .await;
        assert_eq!(local_contacts.contacts().len(), 1);
        assert_eq!(remote_contacts.contacts().len(), 1);
    }

    #[tokio::test]
    async fn contact_decision_verifies_against_request_bound_advertisement_after_withdrawal() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let refreshed = wait_for_visible_peer(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        let advertisement_id = refreshed.visible_people()[0].advertisement_id().to_string();
        let remote_profile_did = remote_profile.document().profile_did.clone();
        let advertisement_hash = advertisement_id.clone();

        local_service
            .send_contact_request(
                local_store.as_ref(),
                &advertisement_id,
                &local_profile,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let remote_requests = wait_for_incoming_request(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        let request_hash = remote_requests[0].request_hash().to_string();

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                false,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Declined,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();

        for _ in 0..30 {
            let _ = local_service
                .refresh(local_store.as_ref(), &local_profile, current_timestamp())
                .await
                .unwrap();
            if local_store
                .stored_outgoing_contact_request(
                    &advertisement_hash,
                    &remote_profile_did,
                    current_timestamp(),
                )
                .unwrap()
                .is_none()
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert!(local_store.snapshot().unwrap().contacts().is_empty());
        assert!(remote_store.snapshot().unwrap().contacts().is_empty());
        assert!(local_store
            .stored_outgoing_contact_request(
                &advertisement_hash,
                &remote_profile_did,
                current_timestamp(),
            )
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn contact_decision_reuses_stored_receipt_after_outage_then_retry() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        seed_provider.reject_decisions();
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider.clone())
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let _ =
            wait_for_transport_available(&remote_service, remote_store.as_ref(), &remote_profile)
                .await;
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let refreshed = wait_for_visible_peer(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        local_service
            .send_contact_request(
                local_store.as_ref(),
                refreshed.visible_people()[0].advertisement_id(),
                &local_profile,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();

        let remote_requests = wait_for_incoming_request(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        let request_hash = remote_requests[0].request_hash().to_string();
        let (first, second) = tokio::join!(
            remote_service.submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Accepted,
                current_timestamp()
            ),
            remote_service.submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Accepted,
                current_timestamp()
            )
        );
        first.unwrap();
        second.unwrap();

        let stored_receipt = remote_store
            .stored_contact_decision_receipt(&request_hash)
            .unwrap()
            .expect("receipt must remain stored for retry");
        assert!(remote_store
            .pending_incoming_requests(current_timestamp())
            .unwrap()
            .is_empty());
        assert!(local_store.snapshot().unwrap().contacts().is_empty());

        seed_provider.allow_decisions();
        let (first, second) = tokio::join!(
            remote_service.submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Accepted,
                current_timestamp()
            ),
            remote_service.submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Accepted,
                current_timestamp()
            )
        );
        first.unwrap();
        second.unwrap();
        assert_eq!(
            remote_store
                .stored_contact_decision_receipt(&request_hash)
                .unwrap()
                .unwrap(),
            stored_receipt
        );
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        let local_contacts =
            wait_for_contact_count(&local_service, local_store.as_ref(), &local_profile, 1).await;
        let remote_contacts =
            wait_for_contact_count(&remote_service, remote_store.as_ref(), &remote_profile, 1)
                .await;
        assert_eq!(local_contacts.contacts().len(), 1);
        assert_eq!(remote_contacts.contacts().len(), 1);
        assert_eq!(
            local_contacts.contacts()[0].conversation_id(),
            remote_contacts.contacts()[0].conversation_id()
        );

        remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Accepted,
                current_timestamp(),
            )
            .await
            .unwrap();
        assert_eq!(local_store.snapshot().unwrap().contacts().len(), 1);
        assert_eq!(remote_store.snapshot().unwrap().contacts().len(), 1);
    }

    #[tokio::test]
    async fn submit_contact_decision_rejects_different_terminal_decision_for_same_request() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        seed_provider.reject_decisions();
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider.clone())
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let _ =
            wait_for_transport_available(&remote_service, remote_store.as_ref(), &remote_profile)
                .await;
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let refreshed = wait_for_visible_peer(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        local_service
            .send_contact_request(
                local_store.as_ref(),
                refreshed.visible_people()[0].advertisement_id(),
                &local_profile,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();

        let remote_requests = wait_for_incoming_request(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        let request_hash = remote_requests[0].request_hash().to_string();
        remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Accepted,
                current_timestamp(),
            )
            .await
            .unwrap();
        let stored_receipt = remote_store
            .stored_contact_decision_receipt(&request_hash)
            .unwrap()
            .expect("receipt must remain stored after the first failure");

        let second_error = remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                &request_hash,
                CollaborationContactDecision::Declined,
                current_timestamp(),
            )
            .await
            .unwrap_err();
        assert!(second_error
            .to_string()
            .contains("different terminal decision"));
        assert_eq!(
            remote_store
                .stored_contact_decision_receipt(&request_hash)
                .unwrap()
                .unwrap(),
            stored_receipt
        );
        assert_eq!(
            seed_provider.submission_log(),
            vec![LoggedRelayOperation::Request(request_hash)]
        );
    }

    #[tokio::test]
    async fn contact_request_reuses_stored_request_after_outage_then_retry() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        seed_provider.reject_requests();
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider.clone())
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let _ =
            wait_for_transport_available(&remote_service, remote_store.as_ref(), &remote_profile)
                .await;
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let refreshed = wait_for_visible_peer(
            &local_service,
            local_store.as_ref(),
            &local_profile,
            "Remote",
        )
        .await;
        let advertisement_id = refreshed.visible_people()[0].advertisement_id().to_string();
        let remote_profile_did = remote_profile.document().profile_did.clone();
        let advertisement_hash = local_service
            .state
            .lock()
            .unwrap()
            .get(local_profile.document().profile_did.as_str())
            .unwrap()
            .visible_advertisements
            .values()
            .find(|cached| cached.verified.message().envelope_sha256() == advertisement_id)
            .unwrap()
            .verified
            .message()
            .envelope_sha256()
            .to_string();

        let (first, second) = tokio::join!(
            local_service.send_contact_request(
                local_store.as_ref(),
                &advertisement_id,
                &local_profile,
                current_timestamp()
            ),
            local_service.send_contact_request(
                local_store.as_ref(),
                &advertisement_id,
                &local_profile,
                current_timestamp()
            )
        );
        first.unwrap();
        second.unwrap();
        let stored_request = local_store
            .stored_outgoing_contact_request(
                &advertisement_hash,
                &remote_profile_did,
                current_timestamp(),
            )
            .unwrap()
            .expect("request must remain stored for retry");
        // A refused outbox item stays queued, but the pass still reaches the
        // relay's mailbox and query, so Discovery keeps working meanwhile.
        let during_outage = local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        assert!(during_outage.available());
        assert!(remote_store
            .pending_incoming_requests(current_timestamp())
            .unwrap()
            .is_empty());

        seed_provider.allow_requests();
        seed_provider
            .set_request_submission_response(serde_json::json!({"status":"error","data":{}}));
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        assert!(remote_store
            .pending_incoming_requests(current_timestamp())
            .unwrap()
            .is_empty());
        assert_eq!(
            local_store
                .stored_outgoing_contact_request(
                    &advertisement_hash,
                    &remote_profile_did,
                    current_timestamp()
                )
                .unwrap()
                .unwrap(),
            stored_request
        );
        seed_provider.clear_request_submission_response();
        let (first, second) = tokio::join!(
            local_service.send_contact_request(
                local_store.as_ref(),
                &advertisement_id,
                &local_profile,
                current_timestamp()
            ),
            local_service.send_contact_request(
                local_store.as_ref(),
                &advertisement_id,
                &local_profile,
                current_timestamp()
            )
        );
        first.unwrap();
        second.unwrap();
        assert_eq!(
            local_store
                .stored_outgoing_contact_request(
                    &advertisement_hash,
                    &remote_profile_did,
                    current_timestamp()
                )
                .unwrap()
                .unwrap(),
            stored_request
        );
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let remote_requests = wait_for_incoming_request(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        assert_eq!(remote_requests.len(), 1);
        remote_service
            .submit_contact_decision(
                remote_store.as_ref(),
                &remote_profile,
                remote_requests[0].request_hash(),
                CollaborationContactDecision::Accepted,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        let local_contacts =
            wait_for_contact_count(&local_service, local_store.as_ref(), &local_profile, 1).await;
        let remote_contacts =
            wait_for_contact_count(&remote_service, remote_store.as_ref(), &remote_profile, 1)
                .await;
        assert_eq!(
            local_contacts.contacts()[0].conversation_id(),
            remote_contacts.contacts()[0].conversation_id()
        );
    }

    #[tokio::test]
    async fn status_resends_outbox_deterministically_with_budget_4_and_terminal_requests_excluded()
    {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider.clone())
            .await
            .expect("test provider claim");

        let (local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let base_now = current_timestamp();
        let local_advertisement_now = base_now.saturating_sub(200);
        let local_advertisement_bytes = local_service
            .authority
            .prepare_advertisement(&local_profile, local_advertisement_now)
            .unwrap();
        let local_advertisement = verify_collaboration_discovery_advertisement(
            &local_advertisement_bytes,
            &local_service.authority.profile,
            local_advertisement_now,
        )
        .unwrap();
        local_store
            .store_local_advertisement(&local_advertisement_bytes, local_advertisement_now)
            .unwrap();

        let remote_device_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let remote_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&remote_device_key.to_bytes()),
            local_service.network_profile(),
        );
        let remote_profile =
            verified_discovery_profile(&remote_device_key, "Remote", Some("remote"));
        let mut expected_requests = Vec::new();
        let mut expected_decisions = Vec::new();
        let mut terminal_request_hashes = Vec::new();

        for index in (0..TEST_MAX_REQUESTS_PER_SENDER).rev() {
            let request_now = base_now.saturating_sub(100) + index as u64 + 1;
            let remote_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
            let remote_profile = verified_discovery_profile_with(
                &discovery_profile_signing_key(&remote_key),
                &remote_key,
                &format!("Remote Outgoing {index:02}"),
                Some(&format!("remote-outgoing-{index:02}")),
                1,
                None,
                request_now,
            );
            let remote_authority = CollaborationDiscoveryAuthority::new(
                SigningKey::from_bytes(&remote_key.to_bytes()),
                local_service.network_profile(),
            );
            let advertisement =
                cached_advertisement(&remote_authority, &remote_profile, request_now);
            merge_profile_scoped_advertisement(
                &mut seed_provider.inner.state.lock().unwrap().advertisements,
                advertisement.clone(),
            )
            .unwrap();
            let request_bytes = local_service
                .authority
                .prepare_contact_request(&advertisement.verified, &local_profile, request_now)
                .unwrap();
            local_store
                .record_outgoing_contact_request(
                    &request_bytes,
                    &advertisement.envelope_bytes,
                    request_now,
                )
                .unwrap();
            expected_requests.push((
                request_now,
                collaboration_message_envelope_sha256(&request_bytes),
            ));
        }

        for index in (0..TEST_MAX_DECISIONS_PER_SENDER).rev() {
            let request_now = base_now.saturating_sub(50) + index as u64 + 1;
            let request_bytes = remote_authority
                .prepare_contact_request(&local_advertisement, &remote_profile, request_now)
                .unwrap();
            let verified_request = verify_collaboration_contact_request(
                &request_bytes,
                &local_service.authority.profile,
                &local_advertisement,
                request_now,
            )
            .unwrap();
            let decided_at = request_now + 1;
            let decision_bytes = local_service
                .authority
                .prepare_contact_decision_receipt(
                    &verified_request,
                    &local_profile,
                    CollaborationContactDecision::Declined,
                    decided_at,
                )
                .unwrap();
            local_store
                .record_incoming_contact_request(&request_bytes, request_now)
                .unwrap();
            local_store
                .record_contact_decision_receipt(&decision_bytes, decided_at)
                .unwrap();
            seed_provider.inner.state.lock().unwrap().requests.insert(
                verified_request.message().envelope_sha256().to_string(),
                RelayContactRequest {
                    envelope_bytes: request_bytes.clone(),
                    verified: verified_request.clone(),
                    advertisement: CachedAdvertisement {
                        envelope_bytes: local_advertisement_bytes.clone(),
                        verified: local_advertisement.clone(),
                    },
                },
            );
            expected_decisions.push((
                decided_at,
                verified_request.message().envelope_sha256().to_string(),
            ));
        }

        for (decision, offset) in [
            (CollaborationContactDecision::Accepted, 1_u64),
            (CollaborationContactDecision::Declined, 2_u64),
        ] {
            let request_now = base_now.saturating_sub(25) + offset;
            let remote_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
            let remote_profile = verified_discovery_profile_with(
                &discovery_profile_signing_key(&remote_key),
                &remote_key,
                &format!("Terminal {offset}"),
                Some(&format!("terminal-{offset}")),
                1,
                None,
                request_now,
            );
            let remote_authority = CollaborationDiscoveryAuthority::new(
                SigningKey::from_bytes(&remote_key.to_bytes()),
                local_service.network_profile(),
            );
            let advertisement =
                cached_advertisement(&remote_authority, &remote_profile, request_now);
            merge_profile_scoped_advertisement(
                &mut seed_provider.inner.state.lock().unwrap().advertisements,
                advertisement.clone(),
            )
            .unwrap();
            let request_bytes = local_service
                .authority
                .prepare_contact_request(&advertisement.verified, &local_profile, request_now)
                .unwrap();
            let request_hash = collaboration_message_envelope_sha256(&request_bytes);
            local_store
                .record_outgoing_contact_request(
                    &request_bytes,
                    &advertisement.envelope_bytes,
                    request_now,
                )
                .unwrap();
            let decision_bytes = remote_authority
                .prepare_contact_decision_receipt(
                    &verify_collaboration_contact_request(
                        &request_bytes,
                        &local_service.authority.profile,
                        &advertisement.verified,
                        request_now,
                    )
                    .unwrap(),
                    &remote_profile,
                    decision,
                    request_now + 1,
                )
                .unwrap();
            local_store
                .record_contact_decision_receipt(&decision_bytes, request_now + 1)
                .unwrap();
            terminal_request_hashes.push(request_hash);
        }

        let local_device_did = local_service.authority.local_device_did();
        let principal_id = format!("person:local:{}", &local_device_did[8..16]);
        let localhost_root = crate::auth::principal_localhost_root(&principal_id);
        let restarted_store = Arc::new(
            CollaborationContactStore::new(
                &temp.path().join("local"),
                &principal_id,
                &localhost_root,
                local_service.network_profile(),
                &local_profile,
                &local_device_did,
            )
            .unwrap(),
        );
        local_registry
            .unregister_sub_provider(
                crate::collaboration_direct_messages::DIRECT_MESSAGE_PROVIDER_SCHEME,
            )
            .await
            .unwrap();
        local_registry
            .unregister_sub_provider(
                crate::collaboration_profile_updates::PROFILE_UPDATE_PROVIDER_SCHEME,
            )
            .await
            .unwrap();
        local_registry
            .unregister_sub_provider(
                crate::collaboration_custody_messages::CUSTODY_MESSAGE_PROVIDER_SCHEME,
            )
            .await
            .unwrap();
        // A process restart creates a fresh registry. Withdraw the old service's
        // scheme routes as well as its sub-provider routes in this reused fixture.
        for scheme in [
            "collaboration",
            "collaboration-direct",
            "collaboration-profile",
            "collaboration-custody",
        ] {
            crate::provider_claims::unregister(
                &local_registry,
                &crate::provider_claims::ClaimOwner::Builtin(scheme),
                scheme,
            )
            .await
            .unwrap();
        }
        let restarted_service = CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&device_key(&local_service).to_bytes()),
            local_service.network_profile(),
            local_registry.clone(),
        )
        .await
        .unwrap();

        let status = restarted_service
            .local_status(
                restarted_store.as_ref(),
                &local_profile,
                current_timestamp(),
            )
            .unwrap();
        assert!(!status.enabled());
        assert!(status.visible_people().is_empty());
        assert_eq!(
            restarted_store
                .resendable_outgoing_contact_requests(
                    current_timestamp(),
                    MAX_DISCOVERY_QUERY_RESULTS
                )
                .unwrap()
                .len(),
            TEST_MAX_REQUESTS_PER_SENDER
        );
        assert_eq!(
            restarted_store
                .resendable_contact_decisions(current_timestamp(), MAX_DISCOVERY_QUERY_RESULTS)
                .unwrap()
                .len(),
            TEST_MAX_DECISIONS_PER_SENDER
        );
        restarted_service
            .resubmit_pending_outbox(restarted_store.as_ref(), current_timestamp())
            .await
            .unwrap();

        expected_requests.sort_by(|(left_time, left_hash), (right_time, right_hash)| {
            left_time
                .cmp(right_time)
                .then_with(|| left_hash.cmp(right_hash))
        });
        expected_decisions.sort_by(|(left_time, left_hash), (right_time, right_hash)| {
            left_time
                .cmp(right_time)
                .then_with(|| left_hash.cmp(right_hash))
        });
        let mut request_ops = VecDeque::from(
            expected_requests
                .into_iter()
                .map(|(_, hash)| LoggedRelayOperation::Request(hash))
                .collect::<Vec<_>>(),
        );
        let mut decision_ops = VecDeque::from(
            expected_decisions
                .into_iter()
                .map(|(_, hash)| LoggedRelayOperation::Decision(hash))
                .collect::<Vec<_>>(),
        );
        let mut expected_operations = Vec::new();
        let mut prefer_requests = true;
        while expected_operations.len() < MAX_DISCOVERY_OUTBOX_SENDS_PER_SYNC
            && (!request_ops.is_empty() || !decision_ops.is_empty())
        {
            let take_request = match (request_ops.is_empty(), decision_ops.is_empty()) {
                (true, true) => break,
                (false, true) => true,
                (true, false) => false,
                (false, false) => prefer_requests,
            };
            if take_request {
                expected_operations.push(request_ops.pop_front().unwrap());
            } else {
                expected_operations.push(decision_ops.pop_front().unwrap());
            }
            if !request_ops.is_empty() && !decision_ops.is_empty() {
                prefer_requests = !prefer_requests;
            } else {
                prefer_requests = !request_ops.is_empty();
            }
        }
        assert_eq!(
            expected_operations.len(),
            MAX_DISCOVERY_OUTBOX_SENDS_PER_SYNC
        );
        let actual_operations = seed_provider.submission_log();
        assert_eq!(actual_operations, expected_operations);
        assert!(actual_operations.len() <= MAX_DISCOVERY_OUTBOX_SENDS_PER_SYNC);
        assert!(terminal_request_hashes.iter().all(|hash| {
            !actual_operations.iter().any(|operation| match operation {
                LoggedRelayOperation::Request(candidate)
                | LoggedRelayOperation::Decision(candidate) => candidate == hash,
            })
        }));
    }

    #[tokio::test]
    async fn refresh_reports_unavailable_when_mailboxes_fail_even_if_query_succeeds() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider.clone())
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        seed_provider.reject_mailboxes();
        assert!(local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .is_err());
        let status = local_service
            .local_status(local_store.as_ref(), &local_profile, current_timestamp())
            .unwrap();
        assert!(!status.available());
        assert_eq!(status.visible_people().len(), 1);
        assert_eq!(status.visible_people()[0].display_name(), "Remote");
    }

    #[tokio::test]
    async fn disabling_discovery_retains_active_advertisement_when_withdrawal_fails() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider.clone())
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let visible = wait_for_visible_peer(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        assert_eq!(visible.visible_people().len(), 1);

        seed_provider.reject_withdrawals();
        let status = local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                false,
                current_timestamp(),
            )
            .await
            .unwrap();
        assert!(!status.available());
        assert!(!status.enabled());
        assert!(status.remote_visibility_may_remain());
        assert!(status.visible_people().is_empty());

        let local_status = local_service
            .local_status(local_store.as_ref(), &local_profile, current_timestamp())
            .unwrap();
        assert!(!local_status.enabled());
        assert!(local_status.remote_visibility_may_remain());
        assert!(local_status.visible_people().is_empty());
        assert!(local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .is_err());
        seed_provider.allow_withdrawals();
        for response in [
            serde_json::json!({"status":"error","data":{}}),
            serde_json::json!({"status":"ok"}),
        ] {
            seed_provider.set_withdrawal_response(response);
            assert!(local_service
                .refresh(local_store.as_ref(), &local_profile, current_timestamp())
                .await
                .is_err());
            assert!(local_store
                .published_local_advertisement(current_timestamp())
                .unwrap()
                .is_some());
            let status = local_service
                .local_status(local_store.as_ref(), &local_profile, current_timestamp())
                .unwrap();
            assert!(status.remote_visibility_may_remain());
            assert!(!status.available());
        }
        let refreshed = remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        assert_eq!(refreshed.visible_people().len(), 1);
        assert_eq!(refreshed.visible_people()[0].display_name(), "Local");
        let after_remote_ttl = local_service
            .local_status(
                local_store.as_ref(),
                &local_profile,
                current_timestamp()
                    .saturating_add(COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS + 1),
            )
            .unwrap();
        assert!(!after_remote_ttl.remote_visibility_may_remain());
    }

    #[tokio::test]
    async fn disabling_discovery_removes_visible_advertisement_after_successful_withdrawal() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket.clone()],
        )
        .await;
        let (_remote_registry, remote_service, remote_store, _remote_node) = discovery_service(
            &temp.path().join("remote"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let remote_profile = service_profile(&remote_service, "Remote", Some("remote"));

        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        remote_service
            .set_enabled(
                remote_store.as_ref(),
                &remote_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let visible = wait_for_visible_peer(
            &remote_service,
            remote_store.as_ref(),
            &remote_profile,
            "Local",
        )
        .await;
        assert_eq!(visible.visible_people().len(), 1);

        let status = local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                false,
                current_timestamp(),
            )
            .await
            .unwrap();
        assert!(!status.enabled());
        local_service
            .refresh(local_store.as_ref(), &local_profile, current_timestamp())
            .await
            .unwrap();
        let refreshed = remote_service
            .refresh(remote_store.as_ref(), &remote_profile, current_timestamp())
            .await
            .unwrap();
        assert!(refreshed.visible_people().is_empty());
    }

    #[tokio::test]
    async fn invoke_bootstrap_rejects_substituted_node_id_for_ticket() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider = Arc::new(ControllableRelayProvider::new(seed_profile.clone()));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        let cached = local_service
            .prepare_and_store_local_advertisement(
                local_store.as_ref(),
                &local_profile,
                current_timestamp(),
            )
            .unwrap();
        let bad_service = CollaborationDiscoveryService {
            community_membership: local_service.community_membership.clone(),
            authority: local_service.authority.clone(),
            registry: local_service.registry.clone(),
            bootstrap_peers: Arc::new(vec![CollaborationBootstrapPeer {
                node_id: "wrong-node".to_string(),
                connect_ticket: local_service.bootstrap_peers[0].connect_ticket.clone(),
            }]),
            state: local_service.state.clone(),
            profile_updates: local_service.profile_updates.clone(),
            custody_messages: local_service.custody_messages.clone(),
            sync_contexts: local_service.sync_contexts.clone(),
            recovered_profile_roots: local_service.recovered_profile_roots.clone(),
            sync_pass_lock: local_service.sync_pass_lock.clone(),
            intent_mutex: local_service.intent_mutex.clone(),
            direct_messages: local_service.direct_messages.clone(),
            profile_relay_support: local_service.profile_relay_support.clone(),
            profile_outbox: local_service.profile_outbox.clone(),
            acceptance_outbox: local_service.acceptance_outbox.clone(),
            asked_from_public: local_service.asked_from_public.clone(),
            services_line: local_service.services_line.clone(),
        };
        let error = bad_service
            .invoke_bootstrap(
                "query",
                serde_json::to_value(DiscoveryProviderQueryRequest {
                    op: "query".to_string(),
                    advertisement: encode_bytes(&cached.envelope_bytes),
                })
                .unwrap(),
            )
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("is not a canonical Carrier endpoint id"),
            "non-canonical substituted node_id must fail closed before any route is built"
        );
    }

    #[tokio::test]
    async fn invoke_bootstrap_self_peer_uses_carrier_loopback_without_network_connect() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let root = temp.path().join("seed");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();

        let registry = Arc::new(ProviderRegistry::new());
        let did = crate::crypto::encode_signing_key_did(&device_key);
        let node = start_carrier_node_with_registry(
            &device_key,
            &did,
            root.clone(),
            Some(Arc::downgrade(&registry)),
        )
        .await
        .unwrap();
        registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                    node.endpoint.clone(),
                    Arc::downgrade(&registry),
                ),
            ))
            .await;
        registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(node.gossip_state.clone())),
            )
            .await
            .unwrap();

        let self_ticket = ticket_from_peer_provider(&registry).await;
        assert_eq!(self_ticket.node_id, node.endpoint.id().to_string());
        let profile = signed_profile(NETWORK, &trusted, vec![self_ticket.clone()]);
        let principal_id = format!("person:local:{}", &did[8..16]);
        let protection = crate::auth::store_test_principal_root_protection(&root, &principal_id);
        let local_profile = verified_discovery_profile(&device_key, "Seed", Some("seed"));
        let store = Arc::new(
            CollaborationContactStore::new(
                &root,
                &principal_id,
                &protection.localhost_root,
                profile.clone(),
                &local_profile,
                &did,
            )
            .unwrap(),
        );
        let service = CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&device_key.to_bytes()),
            profile,
            registry.clone(),
        )
        .await
        .unwrap();

        let cached = service
            .prepare_and_store_local_advertisement(
                store.as_ref(),
                &local_profile,
                current_timestamp(),
            )
            .unwrap();
        node.shutdown().await;
        let response = service
            .invoke_bootstrap(
                "query",
                serde_json::to_value(DiscoveryProviderQueryRequest {
                    op: "query".to_string(),
                    advertisement: encode_bytes(&cached.envelope_bytes),
                })
                .unwrap(),
            )
            .await
            .expect("self-bootstrap must use authenticated Carrier loopback");
        assert_eq!(
            response.get("status").and_then(|status| status.as_str()),
            Some("ok")
        );
    }

    #[tokio::test]
    async fn invoke_bootstrap_rejects_local_node_id_with_foreign_ticket() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let root = temp.path().join("seed");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();

        let registry = Arc::new(ProviderRegistry::new());
        let did = crate::crypto::encode_signing_key_did(&device_key);
        let node = start_carrier_node_with_registry(
            &device_key,
            &did,
            root.clone(),
            Some(Arc::downgrade(&registry)),
        )
        .await
        .unwrap();
        registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                    node.endpoint.clone(),
                    Arc::downgrade(&registry),
                ),
            ))
            .await;
        registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let self_ticket = ticket_from_peer_provider(&registry).await;
        let profile = signed_profile(NETWORK, &trusted, vec![self_ticket.clone()]);
        let principal_id = format!("person:local:{}", &did[8..16]);
        let protection = crate::auth::store_test_principal_root_protection(&root, &principal_id);
        let local_profile = verified_discovery_profile(&device_key, "Seed", Some("seed"));
        let store = Arc::new(
            CollaborationContactStore::new(
                &root,
                &principal_id,
                &protection.localhost_root,
                profile.clone(),
                &local_profile,
                &did,
            )
            .unwrap(),
        );
        let service = CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&device_key.to_bytes()),
            profile,
            registry.clone(),
        )
        .await
        .unwrap();
        let cached = service
            .prepare_and_store_local_advertisement(
                store.as_ref(),
                &local_profile,
                current_timestamp(),
            )
            .unwrap();

        let foreign_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let foreign_root = temp.path().join("foreign");
        std::fs::create_dir_all(&foreign_root).unwrap();
        std::fs::set_permissions(&foreign_root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let foreign_did = crate::crypto::encode_signing_key_did(&foreign_key);
        let foreign_registry = Arc::new(ProviderRegistry::new());
        let foreign_node = start_carrier_node_with_registry(
            &foreign_key,
            &foreign_did,
            foreign_root,
            Some(Arc::downgrade(&foreign_registry)),
        )
        .await
        .unwrap();
        foreign_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    foreign_node.endpoint.clone(),
                ),
            ))
            .await;
        foreign_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(
                    foreign_node.gossip_state.clone(),
                )),
            )
            .await
            .unwrap();
        let foreign_ticket = ticket_from_peer_provider(&foreign_registry).await;
        let effects = Arc::new(CountingDiscoveryProvider::default());
        // The counting fixture takes the route only after its built-in owner releases it.
        crate::provider_claims::unregister(
            &registry,
            &crate::provider_claims::ClaimOwner::Builtin("collaboration"),
            "collaboration",
        )
        .await
        .unwrap();
        crate::provider_claims::replace_builtin(&registry, "test", effects.clone())
            .await
            .expect("test provider claim");

        let mismatched = CollaborationDiscoveryService {
            community_membership: service.community_membership.clone(),
            authority: service.authority.clone(),
            registry: service.registry.clone(),
            bootstrap_peers: Arc::new(vec![CollaborationBootstrapPeer {
                node_id: self_ticket.node_id.clone(),
                connect_ticket: foreign_ticket.connect_ticket,
            }]),
            state: service.state.clone(),
            profile_updates: service.profile_updates.clone(),
            custody_messages: service.custody_messages.clone(),
            sync_contexts: service.sync_contexts.clone(),
            recovered_profile_roots: service.recovered_profile_roots.clone(),
            sync_pass_lock: service.sync_pass_lock.clone(),
            intent_mutex: service.intent_mutex.clone(),
            direct_messages: service.direct_messages.clone(),
            profile_relay_support: service.profile_relay_support.clone(),
            profile_outbox: service.profile_outbox.clone(),
            acceptance_outbox: service.acceptance_outbox.clone(),
            asked_from_public: service.asked_from_public.clone(),
            services_line: service.services_line.clone(),
        };
        let error = mismatched
            .invoke_bootstrap(
                "query",
                serde_json::to_value(DiscoveryProviderQueryRequest {
                    op: "query".to_string(),
                    advertisement: encode_bytes(&cached.envelope_bytes),
                })
                .unwrap(),
            )
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("peer_did does not match connect_ticket"),
            "unexpected error: {message}"
        );
        assert_eq!(effects.calls.load(Ordering::SeqCst), 0);
        foreign_node.shutdown().await;
        node.shutdown().await;
    }

    #[tokio::test]
    async fn relay_query_excludes_caller_and_bounds_results() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let caller_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let caller_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&caller_key.to_bytes()),
            profile.clone(),
        );
        let caller_advertisement = caller_authority
            .prepare_advertisement(
                &verified_discovery_profile(&caller_key, "Peer 0", None),
                now,
            )
            .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&caller_advertisement),
            })))
            .await
            .unwrap();

        for index in 1..34u8 {
            let key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
            let authority = CollaborationDiscoveryAuthority::new(
                SigningKey::from_bytes(&key.to_bytes()),
                profile.clone(),
            );
            let advertisement = authority
                .prepare_advertisement(
                    &verified_discovery_profile(&key, &format!("Peer {index}"), None),
                    now,
                )
                .unwrap();
            relay
                .send_raw(&from_signer(serde_json::json!({
                    "op": "advertise",
                    "advertisement": encode_bytes(&advertisement),
                })))
                .await
                .unwrap();
        }

        let response = relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "query",
                "advertisement": encode_bytes(&caller_advertisement),
            })))
            .await
            .unwrap();
        let response: DiscoveryProviderAdvertisementResponse =
            serde_json::from_value(response).unwrap();
        let advertisements =
            decode_advertisement_response(&profile, &response, current_timestamp()).unwrap();
        assert_eq!(advertisements.len(), 32);
        assert!(advertisements
            .iter()
            .all(|peer| peer.verified.display_name() != "Peer 0"));
    }

    #[tokio::test]
    async fn relay_conflicting_same_revision_advertisement_preserves_existing_entry() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let profile_signer = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device.to_bytes()),
            profile.clone(),
        );
        let first_profile = verified_discovery_profile_with(
            &profile_signer,
            &device,
            "Alpha",
            Some("alpha"),
            1,
            None,
            now,
        );
        let first_advertisement = authority
            .prepare_advertisement(&first_profile, now)
            .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&first_advertisement),
            })))
            .await
            .unwrap();

        let conflicting_profile = verified_discovery_profile_with(
            &profile_signer,
            &device,
            "Beta",
            Some("beta"),
            1,
            None,
            now + 1,
        );
        let conflicting_advertisement = authority
            .prepare_advertisement(&conflicting_profile, now + 1)
            .unwrap();
        let error = relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&conflicting_advertisement),
            })))
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("conflicting discovery profile revision"));
        {
            let state = relay.state.lock().unwrap();
            let stored = state
                .advertisements
                .get(first_profile.document().profile_did.as_str())
                .unwrap();
            assert_eq!(stored.envelope_bytes, first_advertisement);
        }

        let caller_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let caller_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&caller_key.to_bytes()),
            profile.clone(),
        );
        let caller_advertisement = caller_authority
            .prepare_advertisement(
                &verified_discovery_profile(&caller_key, "Caller", Some("caller")),
                now + 2,
            )
            .unwrap();
        let response = relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "query",
                "advertisement": encode_bytes(&caller_advertisement),
            })))
            .await
            .unwrap();
        let response: DiscoveryProviderAdvertisementResponse =
            serde_json::from_value(response).unwrap();
        assert_eq!(response.data.advertisements.len(), 1);
        assert_eq!(
            decode_bytes(
                response.data.advertisements[0].as_str(),
                "query advertisement response"
            )
            .unwrap(),
            first_advertisement
        );
    }

    #[test]
    fn due_sync_selection_rotates_after_an_outage_backoff() {
        let mut due = BTreeMap::new();
        due.insert("first", 10_u64);
        due.insert("second", 10_u64);
        assert_eq!(select_due_sync_keys(due.into_iter(), 10), vec!["first"]);

        let mut after_first_failure = BTreeMap::new();
        after_first_failure.insert("first", 15_u64);
        after_first_failure.insert("second", 10_u64);
        assert_eq!(
            select_due_sync_keys(after_first_failure.into_iter(), 10),
            vec!["second"]
        );
    }

    #[test]
    fn independent_direct_schedule_runs_when_discovery_is_disabled_not_due_or_failing() {
        let now = 100_u64;
        let mut discovery_next = 200;
        let mut discovery_failures = 0;
        let mut direct_next = now;
        let mut direct_failures = 0;
        assert_eq!(discovery_next.min(direct_next), now);

        update_sync_schedule(
            &mut direct_next,
            &mut direct_failures,
            true,
            DIRECT_SYNC_CADENCE_SECS,
            now,
        );
        assert_eq!(direct_failures, 0);
        assert_eq!(direct_next, now + DIRECT_SYNC_CADENCE_SECS);
        assert_eq!(discovery_next, 200);

        discovery_next = now;
        direct_next = now;
        update_sync_schedule(
            &mut discovery_next,
            &mut discovery_failures,
            false,
            DISCOVERY_SYNC_IDLE_CADENCE_SECS,
            now,
        );
        update_sync_schedule(
            &mut direct_next,
            &mut direct_failures,
            true,
            DIRECT_SYNC_CADENCE_SECS,
            now,
        );
        assert_eq!(discovery_failures, 1);
        assert_eq!(discovery_next, now + DISCOVERY_SYNC_BASE_BACKOFF_SECS);
        assert_eq!(direct_failures, 0);
        assert_eq!(direct_next, now + DIRECT_SYNC_CADENCE_SECS);
    }

    #[test]
    fn independent_direct_schedule_failure_does_not_change_successful_discovery() {
        let now = 100_u64;
        let mut discovery_next = now;
        let mut discovery_failures = 2;
        let mut direct_next = now;
        let mut direct_failures = 0;
        update_sync_schedule(
            &mut discovery_next,
            &mut discovery_failures,
            true,
            DISCOVERY_SYNC_ENABLED_CADENCE_SECS,
            now,
        );
        update_sync_schedule(
            &mut direct_next,
            &mut direct_failures,
            false,
            DIRECT_SYNC_CADENCE_SECS,
            now,
        );
        assert_eq!(discovery_failures, 0);
        assert_eq!(discovery_next, now + DISCOVERY_SYNC_ENABLED_CADENCE_SECS);
        assert_eq!(direct_failures, 1);
        assert_eq!(direct_next, now + DISCOVERY_SYNC_BASE_BACKOFF_SECS);
        assert_eq!(
            select_due_sync_keys(
                [("discovery", discovery_next), ("direct", direct_next)].into_iter(),
                direct_next,
            ),
            vec!["direct"]
        );
    }

    fn first_registered_context<'a>(
        snapshot: &'a serde_json::Value,
        section: &str,
    ) -> &'a serde_json::Value {
        snapshot
            .get(section)
            .and_then(serde_json::Value::as_array)
            .and_then(|contexts| contexts.first())
            .unwrap_or_else(|| panic!("missing {section} context snapshot"))
    }

    #[tokio::test]
    async fn runtime_owned_contexts_install_when_no_session_context_exists() {
        let temp = tempfile::tempdir().unwrap();
        let pair = durable_profile_peer_pair(temp.path()).await;
        let root_a = temp.path().join("a");

        assert_eq!(
            pair.service_a
                .register_runtime_owned_contexts(&root_a)
                .unwrap(),
            1
        );

        let snapshot = pair.service_a.registered_context_snapshot_for_test();
        assert_eq!(
            snapshot["sync"].as_array().map(Vec::len),
            Some(0),
            "runtime-owned registration must not create a session sync context"
        );
        assert_eq!(
            first_registered_context(&snapshot, "direct")["authority"]["kind"],
            "runtime_owned"
        );
        assert_eq!(
            first_registered_context(&snapshot, "profile_updates")["authority"]["kind"],
            "runtime_owned"
        );
    }

    #[tokio::test]
    async fn runtime_owned_profile_refresh_keeps_live_session_authority() {
        let temp = tempfile::tempdir().unwrap();
        let pair = durable_profile_peer_pair(temp.path()).await;
        let root_a = temp.path().join("a");
        let now = crate::auth::now_ts();

        assert_eq!(
            pair.service_a
                .register_runtime_owned_contexts(&root_a)
                .unwrap(),
            1
        );
        let grant = store_home_session_grant_for_test(&root_a, &pair.identity_a, "alice-home", now);
        pair.service_a
            .register_sync_context(
                pair.store_a.clone(),
                pair.identity_a.profile.clone(),
                &grant.session_id,
                Some(&pair.identity_a.proof_binding_id),
                &grant.grant_id,
                now,
            )
            .unwrap();

        let before = pair.service_a.registered_context_snapshot_for_test();
        assert_eq!(
            first_registered_context(&before, "direct")["authority"]["kind"],
            "runtime_owned"
        );
        assert_eq!(
            first_registered_context(&before, "profile_updates")["authority"]["kind"],
            "runtime_owned"
        );

        let renamed = crate::collaboration_profile_authority::update_profile_authority(
            &root_a,
            &pair.identity_a.principal_id,
            &pair.identity_a.localhost_root,
            &pair.identity_a.proof_binding_id,
            "Alice Renamed",
            Some("alice"),
            now + 1,
        )
        .unwrap();
        assert_eq!(
            pair.service_a
                .register_runtime_owned_contexts(&root_a)
                .unwrap(),
            1
        );

        let after = pair.service_a.registered_context_snapshot_for_test();
        assert_eq!(
            first_registered_context(&after, "direct")["authority"]["kind"],
            "runtime_owned"
        );
        assert_eq!(
            first_registered_context(&after, "profile_updates")["authority"]["kind"],
            "runtime_owned"
        );
        assert_eq!(
            first_registered_context(&after, "sync")["authority"]["session_id"],
            grant.session_id
        );
        assert_eq!(
            first_registered_context(&after, "sync")["authority"]["grant_id"],
            grant.grant_id
        );
        assert_eq!(
            first_registered_context(&after, "direct")["authority"]["proof_binding_id"],
            pair.identity_a.proof_binding_id
        );
        assert_eq!(
            first_registered_context(&after, "profile_updates")["authority"]["proof_binding_id"],
            pair.identity_a.proof_binding_id
        );
        assert_eq!(
            first_registered_context(&after, "direct")["profile_revision"],
            renamed.document().revision
        );
        assert_eq!(
            first_registered_context(&after, "profile_updates")["profile_revision"],
            renamed.document().revision
        );
        assert_ne!(
            first_registered_context(&before, "direct")["profile_hash"],
            first_registered_context(&after, "direct")["profile_hash"]
        );
        assert_ne!(
            first_registered_context(&before, "profile_updates")["profile_hash"],
            first_registered_context(&after, "profile_updates")["profile_hash"]
        );
    }

    /// A contact takes a new name while the person is signed out, or while their
    /// session is over. The Home runs, so it learns the name all the same, and
    /// only the person's last passkey ends that.
    #[tokio::test]
    async fn a_running_home_learns_a_contacts_new_name_without_a_session() {
        let temp = tempfile::tempdir().unwrap();
        let pair = durable_profile_peer_pair(temp.path()).await;
        let (root_a, root_b) = (temp.path().join("a"), temp.path().join("b"));
        let now = current_timestamp();
        pair.service_a
            .registry
            .set_carrier_invoker(Arc::new(SoloCarrier {
                from: pair.store_a.local_device_did().to_string(),
                homes: HashMap::from([(
                    pair.store_b.local_device_did().to_string(),
                    pair.service_b.registry.clone(),
                )]),
                ..SoloCarrier::default()
            }))
            .await;
        let announce = async |name: &str, at: u64| {
            crate::collaboration_profile_authority::update_profile_authority(
                &root_a,
                &pair.identity_a.principal_id,
                &pair.identity_a.localhost_root,
                &pair.identity_a.proof_binding_id,
                name,
                Some("alice"),
                at,
            )
            .unwrap();
            let registered = pair.service_a.register_runtime_owned_contexts(&root_a);
            assert_eq!(registered.unwrap(), 1);
            let _ = pair
                .service_a
                .profile_updates
                .announce_pending(pair.store_a.local_profile_did(), now)
                .await;
            pair.store_b.snapshot().unwrap().contacts()[0]
                .remote_display_name()
                .to_string()
        };
        pair.service_b
            .register_runtime_owned_contexts(&root_b)
            .unwrap();
        assert_eq!(announce("Alice At Start", now + 1).await, "Alice At Start");

        // People and Inbox register the person's session like this.
        let earlier = now - 60;
        for (second, (name, sign_out)) in (now + 2..).zip([
            ("Alice Signed Out", true),
            ("Alice After Twelve Hours", false),
        ]) {
            let grant = store_home_session_grant_for_test(&root_b, &pair.identity_b, name, earlier);
            let mut short =
                crate::auth::load_active_session_grant(&root_b, &grant.session_id, earlier)
                    .unwrap();
            short.expires_at = earlier + 1;
            crate::auth::store_session_grant(&root_b, short).unwrap();
            pair.service_b
                .register_sync_context(
                    pair.store_b.clone(),
                    pair.identity_b.profile.clone(),
                    &grant.session_id,
                    Some(&pair.identity_b.proof_binding_id),
                    &grant.grant_id,
                    earlier,
                )
                .unwrap();
            if sign_out {
                crate::auth::revoke_session_grant(&root_b, &grant.session_id, now).unwrap();
            }
            assert_eq!(announce(name, second).await, name);
        }

        crate::auth::revoke_passkey_binding(&root_b, &pair.identity_b.proof_binding_id, now)
            .unwrap();
        assert_eq!(
            announce("Alice Too Late", now + 4).await,
            "Alice After Twelve Hours"
        );
    }

    #[tokio::test]
    async fn independent_direct_schedule_actual_worker_updates_each_result_separately() {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let now = current_timestamp();
        let key = DiscoverySyncContextKey {
            principal_id: pair.store_a.principal_id().to_string(),
            localhost_root: pair.store_a.localhost_root().to_string(),
            profile_did: pair.profile_a.document().profile_did.clone(),
        };
        pair.service_a.sync_contexts.lock().unwrap().insert(
            key.clone(),
            DiscoverySyncContext {
                store: pair.store_a.clone(),
                profile: pair.profile_a.clone(),
                session_id: "worker-test-session".to_string(),
                proof_binding_id: None,
                grant_id: "worker-test-grant".to_string(),
                discovery_next_wake_at: now + 100,
                discovery_failures: 2,
                direct_next_wake_at: now,
                direct_failures: 0,
                profile_next_wake_at: now,
                profile_failures: 0,
                verified_for_test: true,
            },
        );
        let reachable = pair
            .store_a
            .snapshot()
            .unwrap()
            .contacts()
            .iter()
            .find(|contact| contact.conversation_id() == pair.conversation_id)
            .unwrap()
            .remote_profile_did()
            .to_string();
        let direct = pair.service_a.direct_message_service();
        let reachable_envelope = direct
            .persist_outgoing_for_test(
                &key.profile_did,
                "worker-reachable",
                &pair.conversation_id,
                &reachable,
                "reachable",
                now,
            )
            .unwrap();
        pair.service_a.sync_registered_contexts_once(now).await;
        let after_reachable = pair.service_a.sync_contexts.lock().unwrap()[&key].clone();
        assert_eq!(after_reachable.discovery_next_wake_at, now + 100);
        assert_eq!(after_reachable.discovery_failures, 2);
        assert_eq!(
            after_reachable.direct_next_wake_at,
            now + DIRECT_SYNC_CADENCE_SECS
        );
        assert_eq!(after_reachable.direct_failures, 0);
        assert!(
            direct
                .records_for_test(&key.profile_did, now)
                .unwrap()
                .iter()
                .find(|record| record.envelope_bytes == reachable_envelope)
                .unwrap()
                .receipt_settled
        );

        let (offline_did, offline_conversation) = add_offline_accepted_contact(&pair);
        let later = now + DIRECT_SYNC_CADENCE_SECS;
        let offline_envelope = direct
            .persist_outgoing_for_test(
                &key.profile_did,
                "worker-offline",
                &offline_conversation,
                &offline_did,
                "offline",
                later,
            )
            .unwrap();
        {
            let mut contexts = pair.service_a.sync_contexts.lock().unwrap();
            let context = contexts.get_mut(&key).unwrap();
            context.discovery_next_wake_at = later;
            context.discovery_failures = 1;
            context.direct_next_wake_at = later;
            context.direct_failures = 0;
        }
        pair.service_a.sync_registered_contexts_once(later).await;
        let after_offline = pair.service_a.sync_contexts.lock().unwrap()[&key].clone();
        assert_eq!(
            after_offline.discovery_next_wake_at,
            later + DISCOVERY_SYNC_IDLE_CADENCE_SECS
        );
        assert_eq!(after_offline.discovery_failures, 0);
        assert_eq!(
            after_offline.direct_next_wake_at,
            later + DISCOVERY_SYNC_BASE_BACKOFF_SECS
        );
        assert_eq!(after_offline.direct_failures, 1);
        assert!(
            !direct
                .records_for_test(&key.profile_did, later)
                .unwrap()
                .iter()
                .find(|record| record.envelope_bytes == offline_envelope)
                .unwrap()
                .receipt_settled
        );
    }

    /// The meeting server keeps what it holds in memory. Somebody asks, goes
    /// offline, and the server restarts: a request that waited for one pause
    /// between two reads is there, also at a Home that nobody looks at.
    #[tokio::test]
    async fn a_request_is_read_before_the_meeting_server_restarts() {
        assert_eq!(requests_after_restart(false, 10, 60).await, 1);
        assert_eq!(requests_after_restart(true, 2, 20).await, 1, "Public is on");
    }

    /// The mailbox is read at 0. How many requests has this Home after one came
    /// at `asked` and the server's memory was gone at `restarted`?
    async fn requests_after_restart(public: bool, asked: u64, restarted: u64) -> usize {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed = ProfileRelaySeed::start(temp.path(), &trusted).await;
        let _relay = seed.restart_relay().await;
        let home = async |name: &str| {
            discovery_service(
                &temp.path().join(name),
                &trusted,
                &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
                vec![seed.ticket.clone()],
            )
            .await
        };
        let (_a_registry, a_service, a_store, a_node) = home("a").await;
        let (_b_registry, b_service, b_store, _b_node) = home("b").await;
        let a_profile = service_profile(&a_service, "Alma", Some("alma"));
        let b_profile = service_profile(&b_service, "Bo", Some("bo"));
        let b_did = b_profile.document().profile_did.clone();
        // The minute lies around the real time, which the server's clock tells.
        let start = current_timestamp() - 30;
        b_store.set_discovery_enabled(public, start).unwrap();
        b_service.sync_contexts.lock().unwrap().insert(
            DiscoverySyncContextKey {
                principal_id: b_store.principal_id().to_string(),
                localhost_root: b_store.localhost_root().to_string(),
                profile_did: b_did.clone(),
            },
            DiscoverySyncContext {
                store: b_store.clone(),
                profile: b_profile,
                session_id: "restart-session".to_string(),
                proof_binding_id: None,
                grant_id: "restart-grant".to_string(),
                discovery_next_wake_at: start,
                discovery_failures: 0,
                direct_next_wake_at: start + 100,
                direct_failures: 0,
                profile_next_wake_at: start + 100,
                profile_failures: 0,
                verified_for_test: true,
            },
        );
        let waiting = || b_store.pending_incoming_requests(start + 60).unwrap().len();
        b_service.sync_registered_contexts_once(start).await;
        a_service
            .send_profile_contact_request(&a_store, &b_did, &[], &a_profile, start + asked)
            .await
            .unwrap();
        a_service
            .refresh(&a_store, &a_profile, start + asked)
            .await
            .unwrap();
        drop((a_service, a_node));
        assert_eq!(waiting(), 0);
        for second in asked + 1..restarted {
            b_service
                .sync_registered_contexts_once(start + second)
                .await;
        }
        seed.restart_relay().await;
        waiting()
    }

    /// A delivery failed while the clock was three hours ahead. The clock is
    /// right again: the message goes out in the next pass, not in three hours.
    #[tokio::test]
    async fn a_failed_delivery_is_tried_again_after_the_clock_was_put_back() {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let now = current_timestamp();
        let key = DiscoverySyncContextKey {
            principal_id: pair.store_a.principal_id().to_string(),
            localhost_root: pair.store_a.localhost_root().to_string(),
            profile_did: pair.profile_a.document().profile_did.clone(),
        };
        let mut context = DiscoverySyncContext {
            store: pair.store_a.clone(),
            profile: pair.profile_a.clone(),
            session_id: "clock-test-session".to_string(),
            proof_binding_id: None,
            grant_id: "clock-test-grant".to_string(),
            discovery_next_wake_at: 0,
            discovery_failures: 0,
            direct_next_wake_at: 0,
            direct_failures: 0,
            profile_next_wake_at: 0,
            profile_failures: 0,
            verified_for_test: true,
        };
        for (next_wake_at, failures) in [
            (
                &mut context.discovery_next_wake_at,
                &mut context.discovery_failures,
            ),
            (
                &mut context.direct_next_wake_at,
                &mut context.direct_failures,
            ),
            (
                &mut context.profile_next_wake_at,
                &mut context.profile_failures,
            ),
        ] {
            update_sync_schedule(next_wake_at, failures, false, 15, now + 3 * 3_600);
        }
        let contexts = pair.service_a.sync_contexts.clone();
        contexts.lock().unwrap().insert(key.clone(), context);
        let recipient = pair.profile_b.document().profile_did.clone();
        let direct = pair.service_a.direct_message_service();
        let envelope = direct
            .persist_outgoing_for_test(
                &key.profile_did,
                "clock-put-back",
                &pair.conversation_id,
                &recipient,
                "still wanted",
                now,
            )
            .unwrap();
        pair.service_a.sync_registered_contexts_once(now).await;
        let after = contexts.lock().unwrap()[&key].clone();
        for next_wake_at in [
            after.discovery_next_wake_at,
            after.direct_next_wake_at,
            after.profile_next_wake_at,
        ] {
            assert!(next_wake_at <= now + DISCOVERY_SYNC_MAX_BACKOFF_SECS);
        }
        assert!(
            direct
                .records_for_test(&key.profile_did, now)
                .unwrap()
                .iter()
                .find(|record| record.envelope_bytes == envelope)
                .unwrap()
                .receipt_settled
        );
        // A pause that the present clock can have set is kept.
        assert_eq!(sync_wake_at(now + 60, now), now + 60);
        assert_eq!(sync_wake_at(now - 60, now), now - 60);
    }

    #[tokio::test]
    async fn leaving_community_pauses_discovery_but_retains_contacts_and_direct_delivery() {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let membership = Arc::new(
            crate::collaboration_release_network::CommunityMembership::load(
                &temp.path().join("a"),
                NETWORK,
            )
            .unwrap(),
        );
        let service = pair
            .service_a
            .clone()
            .with_community_membership(membership.clone());
        let now = current_timestamp();
        service
            .set_enabled(pair.store_a.as_ref(), &pair.profile_a, true, now)
            .await
            .unwrap();
        let contacts = pair
            .store_a
            .snapshot()
            .unwrap()
            .contacts()
            .iter()
            .map(|contact| contact.conversation_id().to_string())
            .collect::<Vec<_>>();
        membership.set_joined(false).unwrap();
        let status = service
            .refresh(pair.store_a.as_ref(), &pair.profile_a, now)
            .await
            .unwrap();
        assert!(status.community_paused());
        assert!(!status.enabled());
        assert!(!status.available());
        assert!(status.visible_people().is_empty());
        assert!(
            pair.store_a.discovery_enabled().unwrap(),
            "Leave preserves the saved opt-in"
        );
        assert!(
            pair.service_b.community_joined(),
            "another Home's choice stays independent"
        );
        let direct = service.direct_message_service();
        direct
            .send_text(
                &pair.profile_a.document().profile_did,
                "left-home-direct",
                &pair.conversation_id,
                "Direct remains available",
                now,
            )
            .await
            .unwrap();
        assert!(direct
            .records_for_test(&pair.profile_a.document().profile_did, now)
            .unwrap()
            .iter()
            .any(|record| record.receipt_settled));
        assert_eq!(
            pair.service_b
                .direct_message_service()
                .records_for_test(&pair.profile_b.document().profile_did, now)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            pair.store_a
                .snapshot()
                .unwrap()
                .contacts()
                .iter()
                .map(|contact| contact.conversation_id().to_string())
                .collect::<Vec<_>>(),
            contacts
        );
        membership.set_joined(true).unwrap();
        assert!(service
            .local_status(pair.store_a.as_ref(), &pair.profile_a, now)
            .unwrap()
            .enabled());
        assert_eq!(
            pair.service_b
                .direct_message_service()
                .records_for_test(&pair.profile_b.document().profile_did, now)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn client_state_capacity_rejects_new_live_profile_without_mutation() {
        let mut states = BTreeMap::new();
        let existing_keys = (0..MAX_DISCOVERY_CLIENT_STATES)
            .map(|index| format!("did:key:zprofile{index:02}"))
            .collect::<Vec<_>>();
        for (index, profile_did) in existing_keys.iter().enumerate() {
            let mut state = DiscoveryClientState::default();
            state.observed_profile_heads.insert(
                format!("did:key:zhead{index:02}"),
                ObservedProfileHead {
                    revision: 1,
                    profile_envelope_sha256: format!("sha256:{:064x}", index + 1),
                    observed_at: 1,
                },
            );
            states.insert(profile_did.clone(), state);
        }

        let error = match client_state_mut(&mut states, "did:key:znew") {
            Ok(_) => panic!("expected discovery client state capacity error"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("capacity is full"));
        assert_eq!(states.len(), MAX_DISCOVERY_CLIENT_STATES);
        assert!(!states.contains_key("did:key:znew"));
        for profile_did in existing_keys {
            assert!(states.contains_key(&profile_did));
        }
    }

    #[test]
    fn client_state_capacity_discards_only_a_true_default_state() {
        let mut states = BTreeMap::new();
        for index in 0..MAX_DISCOVERY_CLIENT_STATES {
            let mut state = DiscoveryClientState::default();
            if index != 0 {
                state.transport_available = false;
            }
            states.insert(format!("did:key:zprofile{index:02}"), state);
        }
        client_state_mut(&mut states, "did:key:znew").unwrap();
        assert_eq!(states.len(), MAX_DISCOVERY_CLIENT_STATES);
        assert!(states.contains_key("did:key:znew"));
        assert!(!states.contains_key("did:key:zprofile00"));
        for index in 1..MAX_DISCOVERY_CLIENT_STATES {
            assert!(states.contains_key(&format!("did:key:zprofile{index:02}")));
        }

        let mut protected_states = BTreeMap::new();
        for index in 0..MAX_DISCOVERY_CLIENT_STATES {
            let state = DiscoveryClientState {
                remote_visibility_may_remain_until: Some(1_000 + index as u64),
                ..DiscoveryClientState::default()
            };
            protected_states.insert(format!("did:key:zprotected{index:02}"), state);
        }
        let error = match client_state_mut(&mut protected_states, "did:key:znew") {
            Ok(_) => panic!("expected discovery client state capacity error"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("capacity is full"));
        assert!(!protected_states.contains_key("did:key:znew"));
    }

    #[tokio::test]
    async fn relay_withdrawal_uses_exact_advertisement_hash_when_one_device_has_two_profiles() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let device_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_key.to_bytes()),
            profile.clone(),
        );

        let first_profile = verified_discovery_profile_with(
            &discovery_profile_signing_key(&SigningKey::from_bytes(
                &generate_keypair().0.to_bytes(),
            )),
            &device_key,
            "First",
            Some("first"),
            1,
            None,
            now,
        );
        let second_profile = verified_discovery_profile_with(
            &discovery_profile_signing_key(&SigningKey::from_bytes(
                &generate_keypair().0.to_bytes(),
            )),
            &device_key,
            "Second",
            Some("second"),
            1,
            None,
            now + 1,
        );

        let first_advertisement = authority
            .prepare_advertisement(&first_profile, now)
            .unwrap();
        let second_advertisement = authority
            .prepare_advertisement(&second_profile, now + 1)
            .unwrap();
        let verified_first =
            verify_collaboration_discovery_advertisement(&first_advertisement, &profile, now)
                .unwrap();
        let verified_second =
            verify_collaboration_discovery_advertisement(&second_advertisement, &profile, now + 1)
                .unwrap();

        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&first_advertisement),
            })))
            .await
            .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&second_advertisement),
            })))
            .await
            .unwrap();

        let withdrawal = authority
            .prepare_withdrawal(&verified_second, now + 2)
            .unwrap();
        relay
            .send_raw(&serde_json::json!({
                "op": "withdraw",
                "withdrawal": encode_bytes(&withdrawal),
            }))
            .await
            .unwrap();

        let state = relay.state.lock().unwrap();
        assert!(state
            .advertisements
            .contains_key(verified_first.profile_did()));
        assert!(!state
            .advertisements
            .contains_key(verified_second.profile_did()));
        let remaining = state
            .advertisements
            .get(verified_first.profile_did())
            .unwrap();
        assert_eq!(remaining.envelope_bytes, first_advertisement);
    }

    #[tokio::test]
    async fn relay_mailboxes_are_profile_scoped_and_require_bound_profile_devices() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(network_profile.clone());
        let now = current_timestamp();

        let profile_a_device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile_a_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&profile_a_device.to_bytes()),
            network_profile.clone(),
        );
        let profile_a = verified_discovery_profile(&profile_a_device, "Profile A", Some("a"));

        let profile_b_signing_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let revoked_profile_b_device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile_b_device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile_b_v1 = verified_discovery_profile_with(
            &profile_b_signing_key,
            &revoked_profile_b_device,
            "Profile B",
            Some("b"),
            1,
            None,
            now,
        );
        let profile_b = verified_discovery_profile_with(
            &profile_b_signing_key,
            &profile_b_device,
            "Profile B",
            Some("b"),
            2,
            Some(&profile_hash(&profile_b_v1)),
            now + 1,
        );
        let profile_b_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&profile_b_device.to_bytes()),
            network_profile.clone(),
        );
        let revoked_profile_b_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&revoked_profile_b_device.to_bytes()),
            network_profile.clone(),
        );

        let requester_device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let requester_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&requester_device.to_bytes()),
            network_profile.clone(),
        );
        let requester_profile =
            verified_discovery_profile(&requester_device, "Requester", Some("requester"));

        let profile_b_advertisement = profile_b_authority
            .prepare_advertisement(&profile_b, now + 1)
            .unwrap();
        let verified_profile_b_advertisement = verify_collaboration_discovery_advertisement(
            &profile_b_advertisement,
            &network_profile,
            now + 1,
        )
        .unwrap();
        let requester_advertisement = requester_authority
            .prepare_advertisement(&requester_profile, now + 1)
            .unwrap();
        let verified_requester_advertisement = verify_collaboration_discovery_advertisement(
            &requester_advertisement,
            &network_profile,
            now + 1,
        )
        .unwrap();
        for advertisement in [&profile_b_advertisement, &requester_advertisement] {
            relay
                .send_raw(&from_signer(serde_json::json!({
                    "op": "advertise",
                    "advertisement": encode_bytes(advertisement),
                })))
                .await
                .unwrap();
        }

        let inbound_request = requester_authority
            .prepare_contact_request(
                &verified_profile_b_advertisement,
                &requester_profile,
                now + 2,
            )
            .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "send_contact_request",
                "request": encode_bytes(&inbound_request),
            })))
            .await
            .unwrap();

        let profile_a_request_poll = profile_a_authority
            .prepare_mailbox_poll(
                &profile_a,
                CollaborationDiscoveryMailboxKind::Requests,
                now + 3,
            )
            .unwrap();
        let profile_a_response = relay
            .send_raw(&serde_json::json!({
                "op": "poll_requests",
                "poll": encode_bytes(&profile_a_request_poll),
            }))
            .await
            .unwrap();
        assert!(profile_a_response["data"]["requests"]
            .as_array()
            .unwrap()
            .is_empty());

        let claimed_profile_b_request_poll = profile_a_authority
            .sign_message(
                &profile_b.document().profile_did,
                COLLABORATION_DISCOVERY_DIRECTORY_ID,
                CollaborationRecipient {
                    kind: CollaborationRecipientKind::Profile,
                    id: profile_b.document().profile_did.clone(),
                },
                COLLABORATION_DISCOVERY_MAILBOX_POLL_PAYLOAD_TYPE,
                serde_json::to_value(CollaborationDiscoveryMailboxPollPayload {
                    mailbox_kind: CollaborationDiscoveryMailboxKind::Requests,
                    profile_did: profile_b.document().profile_did.clone(),
                })
                .unwrap(),
                CollaborationMessageTiming {
                    created_at: now + 3,
                    ttl_secs: COLLABORATION_DISCOVERY_CONTROL_TTL_SECS,
                },
            )
            .unwrap();
        let claimed_response = relay
            .send_raw(&serde_json::json!({
                "op": "poll_requests",
                "poll": encode_bytes(&claimed_profile_b_request_poll),
            }))
            .await
            .unwrap();
        assert!(claimed_response["data"]["requests"]
            .as_array()
            .unwrap()
            .is_empty());

        let revoked_profile_b_request_poll = revoked_profile_b_authority
            .sign_message(
                &profile_b.document().profile_did,
                COLLABORATION_DISCOVERY_DIRECTORY_ID,
                CollaborationRecipient {
                    kind: CollaborationRecipientKind::Profile,
                    id: profile_b.document().profile_did.clone(),
                },
                COLLABORATION_DISCOVERY_MAILBOX_POLL_PAYLOAD_TYPE,
                serde_json::to_value(CollaborationDiscoveryMailboxPollPayload {
                    mailbox_kind: CollaborationDiscoveryMailboxKind::Requests,
                    profile_did: profile_b.document().profile_did.clone(),
                })
                .unwrap(),
                CollaborationMessageTiming {
                    created_at: now + 3,
                    ttl_secs: COLLABORATION_DISCOVERY_CONTROL_TTL_SECS,
                },
            )
            .unwrap();
        let revoked_response = relay
            .send_raw(&serde_json::json!({
                "op": "poll_requests",
                "poll": encode_bytes(&revoked_profile_b_request_poll),
            }))
            .await
            .unwrap();
        assert!(revoked_response["data"]["requests"]
            .as_array()
            .unwrap()
            .is_empty());

        let profile_b_request_poll = profile_b_authority
            .prepare_mailbox_poll(
                &profile_b,
                CollaborationDiscoveryMailboxKind::Requests,
                now + 3,
            )
            .unwrap();
        for _ in 0..2 {
            let response = relay
                .send_raw(&serde_json::json!({
                    "op": "poll_requests",
                    "poll": encode_bytes(&profile_b_request_poll),
                }))
                .await
                .unwrap();
            assert_eq!(response["data"]["requests"].as_array().unwrap().len(), 1);
        }

        let outgoing_request = profile_b_authority
            .prepare_contact_request(&verified_requester_advertisement, &profile_b, now + 4)
            .unwrap();
        let verified_outgoing_request = verify_collaboration_contact_request(
            &outgoing_request,
            &network_profile,
            &verified_requester_advertisement,
            now + 4,
        )
        .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "send_contact_request",
                "request": encode_bytes(&outgoing_request),
            })))
            .await
            .unwrap();
        let decision = requester_authority
            .prepare_contact_decision_receipt(
                &verified_outgoing_request,
                &requester_profile,
                CollaborationContactDecision::Accepted,
                now + 5,
            )
            .unwrap();
        relay
            .send_raw(&serde_json::json!({
                "op": "submit_contact_decision_receipt",
                "receipt": encode_bytes(&decision),
            }))
            .await
            .unwrap();

        let claimed_profile_b_decision_poll = profile_a_authority
            .sign_message(
                &profile_b.document().profile_did,
                COLLABORATION_DISCOVERY_DIRECTORY_ID,
                CollaborationRecipient {
                    kind: CollaborationRecipientKind::Profile,
                    id: profile_b.document().profile_did.clone(),
                },
                COLLABORATION_DISCOVERY_MAILBOX_POLL_PAYLOAD_TYPE,
                serde_json::to_value(CollaborationDiscoveryMailboxPollPayload {
                    mailbox_kind: CollaborationDiscoveryMailboxKind::Decisions,
                    profile_did: profile_b.document().profile_did.clone(),
                })
                .unwrap(),
                CollaborationMessageTiming {
                    created_at: now + 6,
                    ttl_secs: COLLABORATION_DISCOVERY_CONTROL_TTL_SECS,
                },
            )
            .unwrap();
        let claimed_decision_response = relay
            .send_raw(&serde_json::json!({
                "op": "poll_decisions",
                "poll": encode_bytes(&claimed_profile_b_decision_poll),
            }))
            .await
            .unwrap();
        assert!(claimed_decision_response["data"]["decisions"]
            .as_array()
            .unwrap()
            .is_empty());

        let profile_b_decision_poll = profile_b_authority
            .prepare_mailbox_poll(
                &profile_b,
                CollaborationDiscoveryMailboxKind::Decisions,
                now + 6,
            )
            .unwrap();
        for _ in 0..2 {
            let response = relay
                .send_raw(&serde_json::json!({
                    "op": "poll_decisions",
                    "poll": encode_bytes(&profile_b_decision_poll),
                }))
                .await
                .unwrap();
            assert_eq!(response["data"]["decisions"].as_array().unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn relay_advertisement_capacity_prunes_then_admits_and_replays_at_cap() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();

        {
            let mut state = relay.state.lock().unwrap();
            for index in 0..MAX_DISCOVERY_TOTAL_ADVERTISEMENTS {
                let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
                let authority = CollaborationDiscoveryAuthority::new(
                    SigningKey::from_bytes(&device.to_bytes()),
                    profile.clone(),
                );
                let created_at = if index == 0 {
                    now.saturating_sub(COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS + 1)
                } else {
                    now.saturating_sub(1)
                };
                let advertisement = cached_advertisement(
                    &authority,
                    &verified_discovery_profile(&device, &format!("Peer {index:02}"), None),
                    created_at,
                );
                state.advertisements.insert(
                    advertisement.verified.profile_did().to_string(),
                    advertisement,
                );
            }
        }

        let admitted_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let admitted_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&admitted_key.to_bytes()),
            profile.clone(),
        );
        let admitted_advertisement = admitted_authority
            .prepare_advertisement(
                &verified_discovery_profile(&admitted_key, "Admitted", Some("admitted")),
                now,
            )
            .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&admitted_advertisement),
            })))
            .await
            .unwrap();
        {
            let state = relay.state.lock().unwrap();
            assert_eq!(
                state.advertisements.len(),
                MAX_DISCOVERY_TOTAL_ADVERTISEMENTS
            );
            assert!(state
                .advertisements
                .values()
                .all(|cached| { cached.verified.message().envelope().payload.expires_at > now }));
        }

        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&admitted_advertisement),
            })))
            .await
            .unwrap();

        let rejected_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let rejected_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&rejected_key.to_bytes()),
            profile.clone(),
        );
        let rejected_advertisement = rejected_authority
            .prepare_advertisement(
                &verified_discovery_profile(&rejected_key, "Rejected", Some("rejected")),
                now,
            )
            .unwrap();
        let error = relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&rejected_advertisement),
            })))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("advertisement capacity is full"));
        let rejected_profile =
            verify_collaboration_discovery_advertisement(&rejected_advertisement, &profile, now)
                .unwrap();
        let state = relay.state.lock().unwrap();
        assert_eq!(
            state.advertisements.len(),
            MAX_DISCOVERY_TOTAL_ADVERTISEMENTS
        );
        assert!(!state
            .advertisements
            .contains_key(rejected_profile.profile_did()));
    }

    #[tokio::test]
    async fn relay_request_capacity_replay_and_rejection_are_atomic() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let local_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let local_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&local_key.to_bytes()),
            profile.clone(),
        );
        let local_advertisement = local_authority
            .prepare_advertisement(
                &verified_discovery_profile(&local_key, "Local", Some("local")),
                now,
            )
            .unwrap();
        let verified_local_advertisement =
            verify_collaboration_discovery_advertisement(&local_advertisement, &profile, now)
                .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&local_advertisement),
            })))
            .await
            .unwrap();

        let secondary_local_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let secondary_local_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&secondary_local_key.to_bytes()),
            profile.clone(),
        );
        let secondary_local_advertisement = secondary_local_authority
            .prepare_advertisement(
                &verified_discovery_profile(&secondary_local_key, "Secondary", Some("secondary")),
                now,
            )
            .unwrap();
        let verified_secondary_local_advertisement = verify_collaboration_discovery_advertisement(
            &secondary_local_advertisement,
            &profile,
            now,
        )
        .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&secondary_local_advertisement),
            })))
            .await
            .unwrap();
        let primary_recipient_profile_did = verified_local_advertisement.profile_did().to_string();
        let secondary_recipient_profile_did = verified_secondary_local_advertisement
            .profile_did()
            .to_string();
        let tertiary_local_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let tertiary_local_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&tertiary_local_key.to_bytes()),
            profile.clone(),
        );
        let tertiary_local_advertisement = tertiary_local_authority
            .prepare_advertisement(
                &verified_discovery_profile(&tertiary_local_key, "Tertiary", Some("tertiary")),
                now,
            )
            .unwrap();
        let verified_tertiary_local_advertisement = verify_collaboration_discovery_advertisement(
            &tertiary_local_advertisement,
            &profile,
            now,
        )
        .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&tertiary_local_advertisement),
            })))
            .await
            .unwrap();
        let tertiary_recipient_profile_did = verified_tertiary_local_advertisement
            .profile_did()
            .to_string();
        let mut replay_request = None;
        let mut replay_hash = None;
        {
            let mut state = relay.state.lock().unwrap();
            for index in 0..MAX_DISCOVERY_TOTAL_REQUESTS {
                let remote_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
                let remote_authority = CollaborationDiscoveryAuthority::new(
                    SigningKey::from_bytes(&remote_key.to_bytes()),
                    profile.clone(),
                );
                let remote_profile =
                    verified_discovery_profile(&remote_key, &format!("Remote {index:02}"), None);
                let target_advertisement = if index < (MAX_DISCOVERY_TOTAL_REQUESTS / 2) {
                    &verified_local_advertisement
                } else {
                    &verified_secondary_local_advertisement
                };
                let (mailbox_profile_did, target_cached) =
                    if index < (MAX_DISCOVERY_TOTAL_REQUESTS / 2) {
                        (
                            primary_recipient_profile_did.clone(),
                            CachedAdvertisement {
                                envelope_bytes: local_advertisement.clone(),
                                verified: verified_local_advertisement.clone(),
                            },
                        )
                    } else {
                        (
                            secondary_recipient_profile_did.clone(),
                            CachedAdvertisement {
                                envelope_bytes: secondary_local_advertisement.clone(),
                                verified: verified_secondary_local_advertisement.clone(),
                            },
                        )
                    };
                let request_bytes = remote_authority
                    .prepare_contact_request(
                        target_advertisement,
                        &remote_profile,
                        now + u64::try_from(index).unwrap() + 1,
                    )
                    .unwrap();
                let verified_request = verify_collaboration_contact_request(
                    &request_bytes,
                    &profile,
                    target_advertisement,
                    now + u64::try_from(index).unwrap() + 1,
                )
                .unwrap();
                let request_hash = verified_request.message().envelope_sha256().to_string();
                if index == 0 {
                    replay_request = Some(request_bytes.clone());
                    replay_hash = Some(request_hash.clone());
                }
                state.requests.insert(
                    request_hash.clone(),
                    RelayContactRequest {
                        envelope_bytes: request_bytes,
                        verified: verified_request,
                        advertisement: target_cached,
                    },
                );
                state
                    .request_mailboxes
                    .entry(mailbox_profile_did)
                    .or_default()
                    .push(request_hash);
            }
            assert_eq!(state.requests.len(), MAX_DISCOVERY_TOTAL_REQUESTS);
            assert_eq!(
                total_request_mailbox_entries(&state),
                MAX_DISCOVERY_TOTAL_REQUEST_MAILBOX_ENTRIES
            );
        }
        let recipient_profile_did = primary_recipient_profile_did;

        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "send_contact_request",
                "request": encode_bytes(replay_request.as_ref().unwrap()),
            })))
            .await
            .unwrap();

        let overflow_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let overflow_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&overflow_key.to_bytes()),
            profile.clone(),
        );
        let overflow_request = overflow_authority
            .prepare_contact_request(
                &verified_tertiary_local_advertisement,
                &verified_discovery_profile(&overflow_key, "Overflow", Some("overflow")),
                now + 1,
            )
            .unwrap();
        let overflow_hash = collaboration_message_envelope_sha256(&overflow_request);
        let error = relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "send_contact_request",
                "request": encode_bytes(&overflow_request),
            })))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("request capacity is full"),
            "unexpected request-capacity error: {error}"
        );

        let state = relay.state.lock().unwrap();
        assert_eq!(state.requests.len(), MAX_DISCOVERY_TOTAL_REQUESTS);
        assert_eq!(
            state
                .request_mailboxes
                .get(&recipient_profile_did)
                .map_or(0, Vec::len),
            MAX_DISCOVERY_TOTAL_REQUESTS / 2
        );
        assert!(!state
            .request_mailboxes
            .contains_key(&tertiary_recipient_profile_did));
        assert!(!state.requests.contains_key(&overflow_hash));
        assert!(state
            .request_mailboxes
            .get(&recipient_profile_did)
            .unwrap()
            .contains(replay_hash.as_ref().unwrap()));
    }

    /// One device's listing for a fresh Profile.
    fn listing_for(
        network: &VerifiedCollaborationNetworkProfile,
        device: &SigningKey,
        display_name: &str,
        now: u64,
    ) -> Vec<u8> {
        let profile_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device.to_bytes()),
            network.clone(),
        )
        .prepare_advertisement(
            &verified_discovery_profile_with(&profile_key, device, display_name, None, 1, None, 1),
            now,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn relay_limits_listings_per_home_and_refuses_replays_from_other_homes() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let advertise = |listing: &[u8], source: &str| {
            let relay = &relay;
            let request = from_source(
                serde_json::json!({ "op": "advertise", "advertisement": encode_bytes(listing) }),
                source,
            );
            async move { relay.send_raw(&request).await }
        };
        let stored = |listing: &[u8]| {
            let verified =
                verify_collaboration_discovery_advertisement(listing, &profile, now).unwrap();
            relay
                .state
                .lock()
                .unwrap()
                .advertisements
                .contains_key(verified.profile_did())
        };
        let new_device = || SigningKey::from_bytes(&generate_keypair().0.to_bytes());

        // One Home lists up to the limit, then is refused one more.
        let device = new_device();
        let home = crate::crypto::encode_signing_key_did(&device);
        let listed = (0..MAX_DISCOVERY_ADVERTISEMENTS_PER_DEVICE)
            .map(|index| listing_for(&profile, &device, &format!("Person {index}"), now))
            .collect::<Vec<_>>();
        for listing in &listed {
            advertise(listing, &home).await.unwrap();
        }
        let over = listing_for(&profile, &device, "Over", now);
        let error = advertise(&over, &home).await.unwrap_err();
        assert!(error.to_string().contains("listing limit"), "{error}");
        assert!(!stored(&over));

        // Renewing a stored listing is not a new one.
        advertise(&listed[0], &home).await.unwrap();
        // A query carries the caller's listing and meets the same limit.
        let error = relay
            .send_raw(&from_source(
                serde_json::json!({ "op": "query", "advertisement": encode_bytes(&over) }),
                &home,
            ))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("listing limit"), "{error}");
        assert!(!stored(&over));

        // Another Home is unaffected.
        let other = listing_for(&profile, &new_device(), "Other", now);
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&other),
            })))
            .await
            .unwrap();
        assert!(stored(&other));

        // The Home withdraws a listing. Another Home replays the public bytes
        // to take the freed slot; the relay refuses it, and the owner's
        // replacement still fits.
        let withdrawn = verify_collaboration_discovery_advertisement(&listed[1], &profile, now)
            .unwrap()
            .profile_did()
            .to_string();
        relay
            .state
            .lock()
            .unwrap()
            .advertisements
            .remove(&withdrawn);
        let attacker = test_relay_source();
        let error = advertise(&listed[1], &attacker).await.unwrap_err();
        assert!(error.to_string().contains("signing device"), "{error}");
        assert!(!stored(&listed[1]));
        let error = relay
            .send_raw(&from_source(
                serde_json::json!({ "op": "query", "advertisement": encode_bytes(&listed[1]) }),
                &attacker,
            ))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("signing device"), "{error}");
        advertise(&listing_for(&profile, &device, "Replacement", now), &home)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn relay_limits_contact_requests_per_sender_and_per_home() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let new_key = || SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let mut recipients = Vec::new();
        for index in 0..=MAX_DISCOVERY_REQUESTS_PER_SENDER {
            let listing = listing_for(&profile, &new_key(), &format!("Recipient {index}"), now);
            relay
                .send_raw(&from_signer(serde_json::json!({
                    "op": "advertise",
                    "advertisement": encode_bytes(&listing),
                })))
                .await
                .unwrap();
            recipients.push(
                verify_collaboration_discovery_advertisement(&listing, &profile, now).unwrap(),
            );
        }
        let send = |request: &[u8], source: &str| {
            let relay = &relay;
            let request = from_source(
                serde_json::json!({ "op": "send_contact_request", "request": encode_bytes(request) }),
                source,
            );
            async move { relay.send_raw(&request).await }
        };
        let request_count = || relay.state.lock().unwrap().requests.len();

        // One person reaches the per-sender limit.
        let sender_key = new_key();
        let sender_home = crate::crypto::encode_signing_key_did(&sender_key);
        let sender = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&sender_key.to_bytes()),
            profile.clone(),
        );
        let sender_profile = verified_discovery_profile(&sender_key, "Sender", Some("sender"));
        let mut first_request = None;
        for recipient in &recipients[..MAX_DISCOVERY_REQUESTS_PER_SENDER] {
            let request = sender
                .prepare_contact_request(recipient, &sender_profile, now)
                .unwrap();
            send(&request, &sender_home).await.unwrap();
            first_request.get_or_insert(request);
        }
        let over = sender
            .prepare_contact_request(
                &recipients[MAX_DISCOVERY_REQUESTS_PER_SENDER],
                &sender_profile,
                now,
            )
            .unwrap();
        let error = send(&over, &sender_home).await.unwrap_err();
        assert!(error.to_string().contains("request limit"), "{error}");
        assert_eq!(request_count(), MAX_DISCOVERY_REQUESTS_PER_SENDER);
        // Resending a stored request still succeeds and stores nothing new.
        send(first_request.as_ref().unwrap(), &sender_home)
            .await
            .unwrap();
        assert_eq!(request_count(), MAX_DISCOVERY_REQUESTS_PER_SENDER);

        // One Home reaches the per-Home limit even with fresh Profiles.
        let device = new_key();
        let home = crate::crypto::encode_signing_key_did(&device);
        let authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device.to_bytes()),
            profile.clone(),
        );
        let fresh_request = || {
            authority
                .prepare_contact_request(
                    &recipients[0],
                    &verified_discovery_profile_with(
                        &new_key(),
                        &device,
                        "Fresh",
                        None,
                        1,
                        None,
                        1,
                    ),
                    now,
                )
                .unwrap()
        };
        for _ in 0..MAX_DISCOVERY_REQUESTS_PER_DEVICE {
            send(&fresh_request(), &home).await.unwrap();
        }
        let error = send(&fresh_request(), &home).await.unwrap_err();
        assert!(error.to_string().contains("request limit"), "{error}");
        assert_eq!(
            request_count(),
            MAX_DISCOVERY_REQUESTS_PER_SENDER + MAX_DISCOVERY_REQUESTS_PER_DEVICE
        );

        // Another Home cannot submit a request it did not sign.
        let unsent = sender
            .prepare_contact_request(
                &recipients[MAX_DISCOVERY_REQUESTS_PER_SENDER],
                &sender_profile,
                now,
            )
            .unwrap();
        let error = send(&unsent, &test_relay_source()).await.unwrap_err();
        assert!(error.to_string().contains("signing device"), "{error}");
        assert_eq!(
            request_count(),
            MAX_DISCOVERY_REQUESTS_PER_SENDER + MAX_DISCOVERY_REQUESTS_PER_DEVICE
        );
    }

    #[tokio::test]
    async fn relay_refuses_listings_and_requests_without_an_authenticated_source() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let listing = listing_for(
            &profile,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            "Local",
            now,
        );
        for op in ["advertise", "query"] {
            for request in [
                serde_json::json!({ "op": op, "advertisement": encode_bytes(&listing) }),
                from_source(
                    serde_json::json!({ "op": op, "advertisement": encode_bytes(&listing) }),
                    "not-a-did",
                ),
            ] {
                let error = relay.send_raw(&request).await.unwrap_err();
                assert!(
                    error.to_string().contains("Carrier source endpoint"),
                    "{error}"
                );
            }
        }
        let error = relay
            .send_raw(&serde_json::json!({ "op": "send_contact_request", "request": "" }))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Carrier source endpoint"),
            "{error}"
        );
        let state = relay.state.lock().unwrap();
        assert!(state.advertisements.is_empty());
        assert!(state.requests.is_empty());
    }

    #[tokio::test]
    async fn relay_decision_mailbox_capacity_replay_and_rejection_are_atomic() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let profile = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(profile.clone());
        let now = current_timestamp();
        let local_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let local_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&local_key.to_bytes()),
            profile.clone(),
        );
        let local_profile = verified_discovery_profile(&local_key, "Local", Some("local"));
        let local_advertisement = local_authority
            .prepare_advertisement(&local_profile, now)
            .unwrap();
        let verified_local_advertisement =
            verify_collaboration_discovery_advertisement(&local_advertisement, &profile, now)
                .unwrap();
        relay
            .send_raw(&from_signer(serde_json::json!({
                "op": "advertise",
                "advertisement": encode_bytes(&local_advertisement),
            })))
            .await
            .unwrap();

        let replay_requester_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let replay_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&replay_requester_key.to_bytes()),
            profile.clone(),
        );
        let replay_request = replay_authority
            .prepare_contact_request(
                &verified_local_advertisement,
                &verified_discovery_profile(&replay_requester_key, "Replay", Some("replay")),
                now + 1,
            )
            .unwrap();
        let replay_verified_request = verify_collaboration_contact_request(
            &replay_request,
            &profile,
            &verified_local_advertisement,
            now + 1,
        )
        .unwrap();
        let replay_request_hash = replay_verified_request
            .message()
            .envelope_sha256()
            .to_string();
        let replay_requester_profile_did =
            replay_verified_request.requester_profile_did().to_string();
        let replay_decision = local_authority
            .prepare_contact_decision_receipt(
                &replay_verified_request,
                &local_profile,
                CollaborationContactDecision::Accepted,
                now + 2,
            )
            .unwrap();

        let overflow_requester_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let overflow_authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&overflow_requester_key.to_bytes()),
            profile.clone(),
        );
        let overflow_request = overflow_authority
            .prepare_contact_request(
                &verified_local_advertisement,
                &verified_discovery_profile(&overflow_requester_key, "Overflow", Some("overflow")),
                now + 3,
            )
            .unwrap();
        let overflow_verified_request = verify_collaboration_contact_request(
            &overflow_request,
            &profile,
            &verified_local_advertisement,
            now + 3,
        )
        .unwrap();
        let overflow_request_hash = overflow_verified_request
            .message()
            .envelope_sha256()
            .to_string();
        let overflow_requester_profile_did = overflow_verified_request
            .requester_profile_did()
            .to_string();
        let overflow_decision = local_authority
            .prepare_contact_decision_receipt(
                &overflow_verified_request,
                &local_profile,
                CollaborationContactDecision::Declined,
                now + 4,
            )
            .unwrap();
        let recipient_profile_did = verified_local_advertisement.profile_did().to_string();

        {
            let mut state = relay.state.lock().unwrap();
            state.requests.insert(
                replay_request_hash.clone(),
                RelayContactRequest {
                    envelope_bytes: replay_request.clone(),
                    verified: replay_verified_request.clone(),
                    advertisement: CachedAdvertisement {
                        envelope_bytes: local_advertisement.clone(),
                        verified: verified_local_advertisement.clone(),
                    },
                },
            );
            state.requests.insert(
                overflow_request_hash.clone(),
                RelayContactRequest {
                    envelope_bytes: overflow_request.clone(),
                    verified: overflow_verified_request.clone(),
                    advertisement: CachedAdvertisement {
                        envelope_bytes: local_advertisement.clone(),
                        verified: verified_local_advertisement.clone(),
                    },
                },
            );
            state
                .request_mailboxes
                .entry(recipient_profile_did.clone())
                .or_default()
                .extend([replay_request_hash.clone(), overflow_request_hash.clone()]);
            state.decision_mailboxes.insert(
                replay_requester_profile_did.clone(),
                vec![RelayDecision {
                    envelope_bytes: replay_decision.clone(),
                    request_hash: replay_request_hash.clone(),
                }],
            );
            for index in 1..MAX_DISCOVERY_TOTAL_DECISION_MAILBOX_ENTRIES {
                let requester_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
                let requester_authority = CollaborationDiscoveryAuthority::new(
                    SigningKey::from_bytes(&requester_key.to_bytes()),
                    profile.clone(),
                );
                let requester_profile = verified_discovery_profile(
                    &requester_key,
                    &format!("Mailbox {index:02}"),
                    Some(&format!("mailbox-{index:02}")),
                );
                let request_now = now + 10 + u64::try_from(index).unwrap();
                let request_bytes = requester_authority
                    .prepare_contact_request(
                        &verified_local_advertisement,
                        &requester_profile,
                        request_now,
                    )
                    .unwrap();
                let verified_request = verify_collaboration_contact_request(
                    &request_bytes,
                    &profile,
                    &verified_local_advertisement,
                    request_now,
                )
                .unwrap();
                let request_hash = verified_request.message().envelope_sha256().to_string();
                let decision_bytes = local_authority
                    .prepare_contact_decision_receipt(
                        &verified_request,
                        &local_profile,
                        CollaborationContactDecision::Declined,
                        request_now + 1,
                    )
                    .unwrap();
                state.requests.insert(
                    request_hash.clone(),
                    RelayContactRequest {
                        envelope_bytes: request_bytes,
                        verified: verified_request.clone(),
                        advertisement: CachedAdvertisement {
                            envelope_bytes: local_advertisement.clone(),
                            verified: verified_local_advertisement.clone(),
                        },
                    },
                );
                state.decision_mailboxes.insert(
                    verified_request.requester_profile_did().to_string(),
                    vec![RelayDecision {
                        envelope_bytes: decision_bytes,
                        request_hash,
                    }],
                );
            }
            assert_eq!(
                total_decision_mailbox_entries(&state),
                MAX_DISCOVERY_TOTAL_DECISION_MAILBOX_ENTRIES
            );
        }

        relay
            .send_raw(&serde_json::json!({
                "op": "submit_contact_decision_receipt",
                "receipt": encode_bytes(&replay_decision),
            }))
            .await
            .unwrap();

        let error = relay
            .send_raw(&serde_json::json!({
                "op": "submit_contact_decision_receipt",
                "receipt": encode_bytes(&overflow_decision),
            }))
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("decision mailbox capacity is full"));

        let state = relay.state.lock().unwrap();
        assert_eq!(
            total_decision_mailbox_entries(&state),
            MAX_DISCOVERY_TOTAL_DECISION_MAILBOX_ENTRIES
        );
        assert!(state
            .decision_mailboxes
            .get(&replay_requester_profile_did)
            .unwrap()
            .iter()
            .any(|decision| decision.envelope_bytes == replay_decision));
        assert!(!state
            .decision_mailboxes
            .contains_key(&overflow_requester_profile_did));
        let request_mailbox = state.request_mailboxes.get(&recipient_profile_did).unwrap();
        assert!(!request_mailbox.contains(&replay_request_hash));
        assert!(request_mailbox.contains(&overflow_request_hash));
    }

    /// One Home device and its Profile, as the relay sees a party to a
    /// request by Profile DID.
    struct ProfileContactParty {
        device: SigningKey,
        authority: CollaborationDiscoveryAuthority,
        profile: VerifiedCollaborationProfileDocument,
    }

    impl ProfileContactParty {
        fn new(network: &VerifiedCollaborationNetworkProfile, display_name: &str) -> Self {
            let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
            let profile = verified_discovery_profile(&device, display_name, None);
            Self::with(network, device, profile)
        }

        fn with(
            network: &VerifiedCollaborationNetworkProfile,
            device: SigningKey,
            profile: VerifiedCollaborationProfileDocument,
        ) -> Self {
            let authority = CollaborationDiscoveryAuthority::new(
                SigningKey::from_bytes(&device.to_bytes()),
                network.clone(),
            );
            Self {
                device,
                authority,
                profile,
            }
        }

        fn did(&self) -> String {
            self.profile.document().profile_did.clone()
        }

        fn device_did(&self) -> String {
            crate::crypto::encode_signing_key_did(&self.device)
        }

        fn request_to(&self, recipient_profile_did: &str, now: u64) -> Vec<u8> {
            self.authority
                .prepare_profile_contact_request(recipient_profile_did, &self.profile, now)
                .unwrap()
        }

        fn poll(&self, kind: CollaborationDiscoveryMailboxKind, now: u64) -> serde_json::Value {
            from_source(
                serde_json::json!({
                    "op": PROFILE_CONTACT_POLL_OP,
                    "poll": encode_bytes(
                        &self
                            .authority
                            .prepare_profile_mailbox_poll(&self.profile, kind, now)
                            .unwrap()
                    ),
                }),
                &self.device_did(),
            )
        }

        /// This party's decision on `request`, as the decide op carries it.
        fn decide(
            &self,
            network: &VerifiedCollaborationNetworkProfile,
            request: &[u8],
            decision: CollaborationContactDecision,
            now: u64,
        ) -> serde_json::Value {
            let verified =
                verify_collaboration_profile_contact_request(request, network, now).unwrap();
            let receipt = self
                .authority
                .prepare_profile_contact_decision_receipt(&verified, &self.profile, decision, now)
                .unwrap();
            serde_json::json!({
                "op": PROFILE_CONTACT_DECISION_OP,
                "request": encode_bytes(request),
                "receipt": encode_bytes(&receipt),
                "recipient_profile": encode_bytes(
                    &serde_json::to_vec(self.profile.signed_envelope()).unwrap()
                ),
            })
        }
    }

    /// One relay call at an explicit time, as `send_raw` makes it.
    fn relay_at(
        relay: &CollaborationDiscoveryRelayProvider,
        request: &serde_json::Value,
        now: u64,
    ) -> Result<serde_json::Value, ProviderError> {
        let mut state = relay.state.lock().unwrap();
        relay.prune(now, &mut state);
        match request["op"].as_str().unwrap() {
            PROFILE_CONTACT_SEND_OP => relay.send_profile_contact_request(&mut state, request, now),
            PROFILE_CONTACT_POLL_OP => relay.poll_profile_mailbox(&state, request, now),
            PROFILE_CONTACT_DECISION_OP => {
                relay.submit_profile_contact_decision(&mut state, request, now)
            }
            op => panic!("relay_at does not drive {op}"),
        }
    }

    fn profile_send(request: &[u8], source_endpoint_did: &str) -> serde_json::Value {
        from_source(
            serde_json::json!({ "op": PROFILE_CONTACT_SEND_OP, "request": encode_bytes(request) }),
            source_endpoint_did,
        )
    }

    fn profile_mailbox(response: serde_json::Value) -> DiscoveryProviderProfileMailboxData {
        let response: DiscoveryProviderProfileMailboxResponse =
            serde_json::from_value(response).unwrap();
        assert_eq!(response.status, "ok");
        response.data
    }

    #[test]
    fn relay_profile_requests_need_their_signing_device_and_keep_one_per_pair() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(network.clone());
        let now = current_timestamp();
        let sender = ProfileContactParty::new(&network, "Sender");
        let recipient = ProfileContactParty::new(&network, "Recipient");
        let first = sender.request_to(&recipient.did(), now);

        // Another Home, or the Profile DID itself, is not the signing device;
        // a refused submission stores nothing and spends no rate.
        for source in [test_relay_source(), sender.did()] {
            let error = relay_at(&relay, &profile_send(&first, &source), now).unwrap_err();
            assert!(error.to_string().contains("signing device"), "{error}");
        }
        {
            let state = relay.state.lock().unwrap();
            assert!(state.profile_requests.is_empty());
            assert!(state.profile_request_mailboxes.is_empty());
            assert!(state.profile_request_sent_at.is_empty());
        }

        relay_at(&relay, &profile_send(&first, &sender.device_did()), now).unwrap();
        // A replay is accepted inside the rate interval and stores nothing new.
        relay_at(&relay, &profile_send(&first, &sender.device_did()), now + 1).unwrap();
        assert_eq!(relay.state.lock().unwrap().profile_requests.len(), 1);

        // A newer request to the same person waits for the device interval,
        // then replaces the older one.
        let second = sender.request_to(&recipient.did(), now + 1);
        let error = relay_at(
            &relay,
            &profile_send(&second, &sender.device_did()),
            now + 1,
        )
        .unwrap_err();
        assert!(error.to_string().contains("rate limit"), "{error}");
        let later = now + PROFILE_REQUEST_DEVICE_INTERVAL_SECS + 1;
        relay_at(&relay, &profile_send(&second, &sender.device_did()), later).unwrap();
        let state = relay.state.lock().unwrap();
        let second_hash = collaboration_message_envelope_sha256(&second);
        assert_eq!(
            state.profile_requests.keys().collect::<Vec<_>>(),
            vec![&second_hash]
        );
        assert_eq!(
            state.profile_request_mailboxes.get(&recipient.did()),
            Some(&vec![second_hash.clone()])
        );
        // The v1 Discovery maps never hold a request by DID.
        assert!(state.requests.is_empty());
        assert!(state.request_mailboxes.is_empty());
    }

    #[test]
    fn relay_limits_profile_requests_per_sender_device_recipient_and_in_total() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(network.clone());
        let now = current_timestamp();
        let fresh_did = || {
            crate::crypto::encode_signing_key_did(&SigningKey::from_bytes(
                &generate_keypair().0.to_bytes(),
            ))
        };
        let count = || relay.state.lock().unwrap().profile_requests.len();

        // One Profile reaches the per-sender limit, one request per interval.
        let sender = ProfileContactParty::new(&network, "Sender");
        let mut at = now;
        for _ in 0..MAX_PROFILE_REQUESTS_PER_SENDER {
            let request = sender.request_to(&fresh_did(), at);
            relay_at(&relay, &profile_send(&request, &sender.device_did()), at).unwrap();
            at += PROFILE_REQUEST_DEVICE_INTERVAL_SECS;
        }
        let over = sender.request_to(&fresh_did(), at);
        let error = relay_at(&relay, &profile_send(&over, &sender.device_did()), at).unwrap_err();
        assert!(error.to_string().contains("request limit"), "{error}");
        assert_eq!(count(), MAX_PROFILE_REQUESTS_PER_SENDER);

        // One device reaches the per-device limit even with fresh Profiles.
        let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let fresh_party = || {
            let profile_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
            ProfileContactParty::with(
                &network,
                SigningKey::from_bytes(&device.to_bytes()),
                verified_discovery_profile_with(&profile_key, &device, "Fresh", None, 1, None, 1),
            )
        };
        let device_did = crate::crypto::encode_signing_key_did(&device);
        let mut at = now;
        for _ in 0..MAX_PROFILE_REQUESTS_PER_DEVICE {
            let request = fresh_party().request_to(&fresh_did(), at);
            relay_at(&relay, &profile_send(&request, &device_did), at).unwrap();
            at += PROFILE_REQUEST_DEVICE_INTERVAL_SECS;
        }
        let over = fresh_party().request_to(&fresh_did(), at);
        let error = relay_at(&relay, &profile_send(&over, &device_did), at).unwrap_err();
        assert!(error.to_string().contains("request limit"), "{error}");
        assert_eq!(
            count(),
            MAX_PROFILE_REQUESTS_PER_SENDER + MAX_PROFILE_REQUESTS_PER_DEVICE
        );

        // One person's mailbox holds a bounded number of requests.
        let recipient = fresh_did();
        for index in 0..MAX_PROFILE_REQUESTS_PER_RECIPIENT {
            let party = ProfileContactParty::new(&network, &format!("Asker {index}"));
            let request = party.request_to(&recipient, now);
            relay_at(&relay, &profile_send(&request, &party.device_did()), now).unwrap();
        }
        let party = ProfileContactParty::new(&network, "One more");
        let over = party.request_to(&recipient, now);
        let error = relay_at(&relay, &profile_send(&over, &party.device_did()), now).unwrap_err();
        assert!(error.to_string().contains("mailbox is full"), "{error}");
        let filled = count();
        assert_eq!(
            filled,
            MAX_PROFILE_REQUESTS_PER_SENDER
                + MAX_PROFILE_REQUESTS_PER_DEVICE
                + MAX_PROFILE_REQUESTS_PER_RECIPIENT
        );
        assert!(!relay
            .state
            .lock()
            .unwrap()
            .profile_request_sent_at
            .contains_key(&party.device_did()));

        // The relay total bounds everything; a refusal leaves no trace.
        {
            let mut state = relay.state.lock().unwrap();
            let template = state.profile_requests.values().next().unwrap().clone();
            for index in filled..MAX_PROFILE_TOTAL_REQUESTS {
                state
                    .profile_requests
                    .insert(format!("sha256:{index:064x}"), template.clone());
            }
        }
        let party = ProfileContactParty::new(&network, "Overflow");
        let over = party.request_to(&fresh_did(), now);
        let error = relay_at(&relay, &profile_send(&over, &party.device_did()), now).unwrap_err();
        assert!(error.to_string().contains("capacity is full"), "{error}");
        let state = relay.state.lock().unwrap();
        assert_eq!(state.profile_requests.len(), MAX_PROFILE_TOTAL_REQUESTS);
        assert!(!state
            .profile_requests
            .contains_key(&collaboration_message_envelope_sha256(&over)));
        assert!(!state
            .profile_request_sent_at
            .contains_key(&party.device_did()));
    }

    #[test]
    fn relay_profile_decision_is_self_contained_across_a_relay_restart() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let now = current_timestamp();
        let requester = ProfileContactParty::new(&network, "Requester");
        let recipient = ProfileContactParty::new(&network, "Recipient");
        let request = requester.request_to(&recipient.did(), now);
        let request_hash = collaboration_message_envelope_sha256(&request);

        let relay = CollaborationDiscoveryRelayProvider::new(network.clone());
        relay_at(
            &relay,
            &profile_send(&request, &requester.device_did()),
            now,
        )
        .unwrap();
        // Only the polling Profile's own device may read its mailbox.
        let mut stolen = recipient.poll(CollaborationDiscoveryMailboxKind::Requests, now);
        stolen["_runtime_invocation"]["carrier"]["source_endpoint_did"] =
            serde_json::Value::String(requester.device_did());
        let error = relay_at(&relay, &stolen, now).unwrap_err();
        assert!(error.to_string().contains("signing device"), "{error}");
        let polled = profile_mailbox(
            relay_at(
                &relay,
                &recipient.poll(CollaborationDiscoveryMailboxKind::Requests, now),
                now,
            )
            .unwrap(),
        );
        assert_eq!(polled.requests, vec![encode_bytes(&request)]);
        assert!(polled.decisions.is_empty());

        // The relay restarts: everything in memory is gone, the request too.
        let relay = CollaborationDiscoveryRelayProvider::new(network.clone());
        let accept = recipient.decide(
            &network,
            &request,
            CollaborationContactDecision::Accepted,
            now + 1,
        );
        // Only the device that signed the answer may submit it.
        let error = relay_at(
            &relay,
            &from_source(accept.clone(), &requester.device_did()),
            now + 1,
        )
        .unwrap_err();
        assert!(error.to_string().contains("signing device"), "{error}");
        relay_at(
            &relay,
            &from_source(accept.clone(), &recipient.device_did()),
            now + 1,
        )
        .unwrap();
        // A replay is fine; a different answer to the same request is not.
        relay_at(
            &relay,
            &from_source(accept.clone(), &recipient.device_did()),
            now + 2,
        )
        .unwrap();
        let decline = recipient.decide(
            &network,
            &request,
            CollaborationContactDecision::Declined,
            now + 2,
        );
        let error = relay_at(
            &relay,
            &from_source(decline, &recipient.device_did()),
            now + 2,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("different terminal decision"),
            "{error}"
        );
        // A late resend of the decided request is answered by the entry and
        // not stored again.
        relay_at(
            &relay,
            &profile_send(&request, &requester.device_did()),
            now + 3,
        )
        .unwrap();
        {
            let state = relay.state.lock().unwrap();
            assert!(state.profile_requests.is_empty());
            assert!(state.profile_request_mailboxes.is_empty());
        }

        // The requester reads a self-contained answer that verifies on its own.
        let polled = profile_mailbox(
            relay_at(
                &relay,
                &requester.poll(CollaborationDiscoveryMailboxKind::Decisions, now + 3),
                now + 3,
            )
            .unwrap(),
        );
        assert!(polled.requests.is_empty());
        assert_eq!(polled.decisions.len(), 1);
        let entry = &polled.decisions[0];
        assert_eq!(entry.receipt, accept["receipt"].as_str().unwrap());
        let profile_bytes = decode_bytes(&entry.recipient_profile, "test Profile").unwrap();
        let signed: crate::collaboration_profile_authority::SignedCollaborationProfileDocument =
            serde_json::from_slice(&profile_bytes).unwrap();
        let answered_by =
            crate::collaboration_profile_authority::verify_signed_profile_document(&signed)
                .unwrap();
        assert_eq!(answered_by.document().profile_did, recipient.did());
        let verified_request =
            verify_collaboration_profile_contact_request(&request, &network, now + 3).unwrap();
        let receipt = verify_collaboration_profile_contact_decision_receipt(
            &decode_bytes(&entry.receipt, "test receipt").unwrap(),
            &verified_request,
            &answered_by,
            now + 3,
        )
        .unwrap();
        assert_eq!(
            receipt.envelope().payload.request_envelope_sha256,
            request_hash
        );
        // The decider's own decision mailbox is not the requester's.
        let polled = profile_mailbox(
            relay_at(
                &relay,
                &recipient.poll(CollaborationDiscoveryMailboxKind::Decisions, now + 3),
                now + 3,
            )
            .unwrap(),
        );
        assert!(polled.decisions.is_empty());

        // The entry outlives prune without the request, until its own expiry.
        let expires_at = verified_request.message().envelope().payload.expires_at;
        {
            let mut state = relay.state.lock().unwrap();
            relay.prune(expires_at - 1, &mut state);
            assert_eq!(
                state
                    .profile_decision_mailboxes
                    .get(&requester.did())
                    .map(Vec::len),
                Some(1)
            );
            relay.prune(expires_at + MAX_COLLABORATION_CLOCK_SKEW_SECS, &mut state);
            assert!(state.profile_decision_mailboxes.is_empty());
        }
    }

    #[tokio::test]
    async fn alpha25_mailbox_polls_never_see_requests_or_answers_addressed_by_did() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network = signed_profile(NETWORK, &trusted, Vec::new());
        let relay = CollaborationDiscoveryRelayProvider::new(network.clone());
        let now = current_timestamp();
        let recipient = ProfileContactParty::new(&network, "Recipient");
        let answered = ProfileContactParty::new(&network, "Answered");
        let waiting = ProfileContactParty::new(&network, "Waiting");

        // One request by DID is answered (a decision entry for `answered`),
        // one still waits in the recipient's Profile mailbox.
        let answered_request = answered.request_to(&recipient.did(), now);
        relay
            .send_raw(&profile_send(&answered_request, &answered.device_did()))
            .await
            .unwrap();
        relay
            .send_raw(&from_source(
                recipient.decide(
                    &network,
                    &answered_request,
                    CollaborationContactDecision::Accepted,
                    now,
                ),
                &recipient.device_did(),
            ))
            .await
            .unwrap();
        let waiting_request = waiting.request_to(&recipient.did(), now);
        relay
            .send_raw(&profile_send(&waiting_request, &waiting.device_did()))
            .await
            .unwrap();

        // An alpha.25 Home polls the v1 mailboxes with v1 polls and parses
        // the answer with its own unknown-field-denying shape.
        let v1_poll = |party: &ProfileContactParty, op: &str, kind| {
            serde_json::json!({
                "op": op,
                "poll": encode_bytes(
                    &party
                        .authority
                        .prepare_mailbox_poll(&party.profile, kind, now)
                        .unwrap()
                ),
            })
        };
        for (party, op, kind) in [
            (
                &recipient,
                "poll_requests",
                CollaborationDiscoveryMailboxKind::Requests,
            ),
            (
                &recipient,
                "poll_decisions",
                CollaborationDiscoveryMailboxKind::Decisions,
            ),
            (
                &answered,
                "poll_decisions",
                CollaborationDiscoveryMailboxKind::Decisions,
            ),
            (
                &waiting,
                "poll_requests",
                CollaborationDiscoveryMailboxKind::Requests,
            ),
        ] {
            let response = relay.send_raw(&v1_poll(party, op, kind)).await.unwrap();
            let response: DiscoveryProviderMailboxResponse =
                serde_json::from_value(response).unwrap();
            assert_eq!(response.status, "ok");
            assert!(response.data.requests.is_empty(), "{op}");
            assert!(response.data.decisions.is_empty(), "{op}");
        }
        // A poll of either kind is refused by the other kind's op.
        let mut profile_poll_on_v1_op =
            recipient.poll(CollaborationDiscoveryMailboxKind::Requests, now);
        profile_poll_on_v1_op["op"] = serde_json::Value::String("poll_requests".to_string());
        assert!(relay.send_raw(&profile_poll_on_v1_op).await.is_err());
        let v1_poll_on_profile_op = from_source(
            v1_poll(
                &recipient,
                PROFILE_CONTACT_POLL_OP,
                CollaborationDiscoveryMailboxKind::Requests,
            ),
            &recipient.device_did(),
        );
        assert!(relay.send_raw(&v1_poll_on_profile_op).await.is_err());

        // Both entries are still there for a 0.8.0 Home.
        let polled = profile_mailbox(
            relay
                .send_raw(&recipient.poll(CollaborationDiscoveryMailboxKind::Requests, now))
                .await
                .unwrap(),
        );
        assert_eq!(polled.requests, vec![encode_bytes(&waiting_request)]);
        let polled = profile_mailbox(
            relay
                .send_raw(&answered.poll(CollaborationDiscoveryMailboxKind::Decisions, now))
                .await
                .unwrap(),
        );
        assert_eq!(polled.decisions.len(), 1);
    }

    #[test]
    fn decode_response_is_stably_ordered_across_input_permutations() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let device_a = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_b = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_c = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority_a = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_a.to_bytes()),
            network_profile.clone(),
        );
        let authority_b = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_b.to_bytes()),
            network_profile.clone(),
        );
        let authority_c = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_c.to_bytes()),
            network_profile.clone(),
        );
        let ad_a = cached_advertisement(
            &authority_a,
            &verified_discovery_profile(&device_a, "Alpha", Some("alpha")),
            100,
        );
        let ad_b = cached_advertisement(
            &authority_b,
            &verified_discovery_profile(&device_b, "Beta", Some("beta")),
            101,
        );
        let ad_c = cached_advertisement(
            &authority_c,
            &verified_discovery_profile(&device_c, "Gamma", Some("gamma")),
            99,
        );
        let ordered_ids = |ads: &[CachedAdvertisement]| -> Vec<String> {
            decode_advertisement_response(
                &network_profile,
                &DiscoveryProviderAdvertisementResponse {
                    status: "ok".to_string(),
                    data: DiscoveryProviderAdvertisementData {
                        advertisements: ads
                            .iter()
                            .map(|ad| encode_bytes(&ad.envelope_bytes))
                            .collect(),
                    },
                },
                101,
            )
            .unwrap()
            .into_iter()
            .map(|ad| ad.verified.message().envelope_sha256().to_string())
            .collect()
        };
        let expected = ordered_ids(&[ad_a.clone(), ad_b.clone(), ad_c.clone()]);
        assert_eq!(
            ordered_ids(&[ad_c.clone(), ad_a.clone(), ad_b.clone()]),
            expected
        );
        assert_eq!(ordered_ids(&[ad_b, ad_c, ad_a]), expected);
    }

    #[test]
    fn decode_response_deduplicates_same_profile_revision_from_multiple_devices() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let shared_profile_signer = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_a = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_b = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let shared_profile = signed_profile_document_for_test(
            &shared_profile_signer,
            "Shared Person",
            Some("shared"),
            1,
            None,
            10,
            vec![
                crate::crypto::encode_signing_key_did(&device_a),
                crate::crypto::encode_signing_key_did(&device_b),
            ],
        )
        .unwrap();
        let authority_a = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_a.to_bytes()),
            network_profile.clone(),
        );
        let authority_b = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_b.to_bytes()),
            network_profile.clone(),
        );
        let ad_a = cached_advertisement(&authority_a, &shared_profile, 100);
        let ad_b = cached_advertisement(&authority_b, &shared_profile, 100);
        let expected = if compare_cached_advertisements(&ad_a, &ad_b).is_gt() {
            ad_a.verified.message().envelope_sha256().to_string()
        } else {
            ad_b.verified.message().envelope_sha256().to_string()
        };
        let response = DiscoveryProviderAdvertisementResponse {
            status: "ok".to_string(),
            data: DiscoveryProviderAdvertisementData {
                advertisements: vec![
                    encode_bytes(&ad_a.envelope_bytes),
                    encode_bytes(&ad_b.envelope_bytes),
                ],
            },
        };

        let advertisements =
            decode_advertisement_response(&network_profile, &response, 100).unwrap();
        assert_eq!(advertisements.len(), 1);
        assert_eq!(
            advertisements[0].verified.profile_did(),
            shared_profile.document().profile_did
        );
        assert_eq!(
            advertisements[0].verified.message().envelope_sha256(),
            expected
        );
    }

    #[test]
    fn decode_response_accepts_exact_duplicate_advertisements_idempotently() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device.to_bytes()),
            network_profile.clone(),
        );
        let advertisement = cached_advertisement(
            &authority,
            &verified_discovery_profile(&device, "Shared Person", Some("shared")),
            100,
        );
        let response = DiscoveryProviderAdvertisementResponse {
            status: "ok".to_string(),
            data: DiscoveryProviderAdvertisementData {
                advertisements: vec![
                    encode_bytes(&advertisement.envelope_bytes),
                    encode_bytes(&advertisement.envelope_bytes),
                ],
            },
        };

        let advertisements =
            decode_advertisement_response(&network_profile, &response, 100).unwrap();
        assert_eq!(advertisements.len(), 1);
        assert_eq!(
            advertisements[0].verified.message().envelope_sha256(),
            advertisement.verified.message().envelope_sha256()
        );
    }

    #[test]
    fn decode_response_keeps_same_display_name_for_distinct_profiles_separate() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let device_a = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device_b = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority_a = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_a.to_bytes()),
            network_profile.clone(),
        );
        let authority_b = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device_b.to_bytes()),
            network_profile.clone(),
        );
        let ad_a = cached_advertisement(
            &authority_a,
            &verified_discovery_profile(&device_a, "Same Name", Some("one")),
            100,
        );
        let ad_b = cached_advertisement(
            &authority_b,
            &verified_discovery_profile(&device_b, "Same Name", Some("two")),
            101,
        );
        let response = DiscoveryProviderAdvertisementResponse {
            status: "ok".to_string(),
            data: DiscoveryProviderAdvertisementData {
                advertisements: vec![
                    encode_bytes(&ad_a.envelope_bytes),
                    encode_bytes(&ad_b.envelope_bytes),
                ],
            },
        };

        let advertisements =
            decode_advertisement_response(&network_profile, &response, 101).unwrap();
        assert_eq!(advertisements.len(), 2);
        assert_eq!(
            advertisements
                .iter()
                .filter(|ad| ad.verified.display_name() == "Same Name")
                .count(),
            2
        );
        assert_ne!(
            advertisements[0].verified.profile_did(),
            advertisements[1].verified.profile_did()
        );
    }

    #[test]
    fn decode_response_rejects_raw_cardinality_over_limit_before_decoding() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let response = DiscoveryProviderAdvertisementResponse {
            status: "ok".to_string(),
            data: DiscoveryProviderAdvertisementData {
                advertisements: vec![
                    "not-even-base64".to_string();
                    MAX_DISCOVERY_QUERY_RESULTS + 1
                ],
            },
        };

        let error = match decode_advertisement_response(&network_profile, &response, 100) {
            Ok(_) => panic!("expected raw advertisement cardinality rejection"),
            Err(error) => error,
        };
        assert!(error
            .to_string()
            .contains("discovery query returned too many advertisements"));
    }

    #[test]
    fn observed_profile_heads_prevent_downgrade_after_visibility_gap() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let profile_signer = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device.to_bytes()),
            network_profile,
        );
        let revision_one = cached_advertisement(
            &authority,
            &verified_discovery_profile_with(
                &profile_signer,
                &device,
                "Downgrade Test",
                Some("v1"),
                1,
                None,
                10,
            ),
            10,
        );
        let revision_two = cached_advertisement(
            &authority,
            &verified_discovery_profile_with(
                &profile_signer,
                &device,
                "Downgrade Test",
                Some("v2"),
                2,
                Some(&revision_one.verified.profile_envelope_sha256().unwrap()),
                20,
            ),
            20,
        );
        let mut state = DiscoveryClientState {
            current_advertisement: None,
            visible_advertisements: BTreeMap::new(),
            observed_profile_heads: BTreeMap::new(),
            remote_visibility_may_remain_until: None,
            transport_available: false,
            connecting: false,
        };

        apply_decoded_advertisements(&mut state, vec![revision_two.clone()], true).unwrap();
        assert_eq!(state.visible_advertisements.len(), 1);
        apply_decoded_advertisements(&mut state, Vec::new(), true).unwrap();
        assert!(state.visible_advertisements.is_empty());
        apply_decoded_advertisements(&mut state, vec![revision_one], true).unwrap();
        assert!(state.visible_advertisements.is_empty());
        let head = state
            .observed_profile_heads
            .get(revision_two.verified.profile_did())
            .unwrap();
        assert_eq!(head.revision, 2);
        assert_eq!(
            head.profile_envelope_sha256,
            revision_two.verified.profile_envelope_sha256().unwrap()
        );
    }

    #[test]
    fn observed_profile_head_pruning_evicts_deterministically() {
        let mut heads = BTreeMap::new();
        for index in 0..=MAX_DISCOVERY_QUERY_RESULTS {
            heads.insert(
                format!("profile-{index:02}"),
                ObservedProfileHead {
                    revision: 1,
                    profile_envelope_sha256: format!("sha256:{index:064x}"),
                    observed_at: 10,
                },
            );
        }

        prune_observed_profile_heads(&mut heads);
        assert_eq!(heads.len(), MAX_DISCOVERY_QUERY_RESULTS);
        assert!(!heads.contains_key("profile-00"));
        assert!(heads.contains_key("profile-01"));
        assert!(heads.contains_key(&format!("profile-{:02}", MAX_DISCOVERY_QUERY_RESULTS)));
    }

    #[test]
    fn conflicting_equal_revision_response_is_atomic() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let profile_signer = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let authority = CollaborationDiscoveryAuthority::new(
            SigningKey::from_bytes(&device.to_bytes()),
            network_profile,
        );
        let first = cached_advertisement(
            &authority,
            &verified_discovery_profile_with(
                &profile_signer,
                &device,
                "Conflict Test",
                Some("one"),
                1,
                None,
                10,
            ),
            10,
        );
        let conflicting = cached_advertisement(
            &authority,
            &verified_discovery_profile_with(
                &profile_signer,
                &device,
                "Conflict Test",
                Some("two"),
                1,
                None,
                11,
            ),
            11,
        );
        let mut state = DiscoveryClientState {
            current_advertisement: None,
            visible_advertisements: BTreeMap::new(),
            observed_profile_heads: BTreeMap::new(),
            remote_visibility_may_remain_until: None,
            transport_available: false,
            connecting: false,
        };

        let error =
            apply_decoded_advertisements(&mut state, vec![first, conflicting], true).unwrap_err();
        assert!(error
            .to_string()
            .contains("conflicting discovery profile revision for the same profile DID"));
        assert!(state.visible_advertisements.is_empty());
        assert!(state.observed_profile_heads.is_empty());
        assert!(!state.transport_available);
    }

    /// Anna restores a Recovery Kit: the same revision number now has other
    /// content. Only Anna is left out of the next answer, and is back with
    /// the next update.
    #[test]
    fn a_restored_profile_does_not_hold_up_the_rest_of_the_public_list() {
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let network_profile = signed_profile(NETWORK, &trusted, Vec::new());
        let anna = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let old_computer = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let new_computer = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let listed = |person: &SigningKey, device: &SigningKey, name, revision, at| {
            let previous = (revision > 1).then(|| format!("sha256:{}", "a".repeat(64)));
            cached_advertisement(
                &CollaborationDiscoveryAuthority::new(
                    SigningKey::from_bytes(&device.to_bytes()),
                    network_profile.clone(),
                ),
                &verified_discovery_profile_with(
                    person,
                    device,
                    name,
                    None,
                    revision,
                    previous.as_deref(),
                    at,
                ),
                at,
            )
        };
        let shown = |state: &DiscoveryClientState| {
            let mut names = state
                .visible_advertisements
                .values()
                .map(|cached| cached.verified.display_name().to_string())
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        let mut state = DiscoveryClientState::default();
        let before = listed(&anna, &old_computer, "Anna Renamed", 2, 10);
        apply_decoded_advertisements(&mut state, vec![before], true).unwrap();
        assert_eq!(shown(&state), ["Anna Renamed"]);

        let restored = listed(&anna, &new_computer, "Anna", 2, 20);
        let third_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let third_device = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let third = listed(&third_key, &third_device, "Third", 1, 20);
        apply_decoded_advertisements(&mut state, vec![restored, third.clone()], true).unwrap();
        assert_eq!(shown(&state), ["Third"]);

        let updated = listed(&anna, &new_computer, "Anna", 3, 30);
        apply_decoded_advertisements(&mut state, vec![updated, third], true).unwrap();
        assert_eq!(shown(&state), ["Anna", "Third"]);
    }

    #[tokio::test]
    async fn discovery_status_is_disabled_by_default() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket]);
        let seed_provider: Arc<dyn Provider> = Arc::new(CollaborationDiscoveryRelayProvider::new(
            seed_profile.clone(),
        ));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_registry, service, store, _node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![],
        )
        .await;

        let profile = service_profile(&service, "Local", Some("local"));
        let status = service
            .status(store.as_ref(), &profile, current_timestamp())
            .await
            .unwrap();
        assert!(!status.enabled());
        assert!(status.visible_people().is_empty());
        assert!(status.incoming_requests().is_empty());
    }

    #[tokio::test]
    async fn turning_public_on_during_withdrawal_stays_connecting() {
        let temp = tempfile::tempdir().unwrap();
        let trusted = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
        let seed_registry = Arc::new(ProviderRegistry::new());
        let seed_did = crate::crypto::encode_signing_key_did(&seed_key);
        let seed_node = start_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            temp.path().join("seed"),
            Some(Arc::downgrade(&seed_registry)),
        )
        .await
        .unwrap();
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                    seed_node.endpoint.clone(),
                ),
            ))
            .await;
        seed_registry
            .register_sub_provider(
                "peer",
                Arc::new(CarrierGossipProvider::new(seed_node.gossip_state.clone())),
            )
            .await
            .unwrap();
        let seed_ticket = ticket_from_peer_provider(&seed_registry).await;
        let seed_profile = signed_profile(NETWORK, &trusted, vec![seed_ticket.clone()]);
        let seed_provider: Arc<dyn Provider> = Arc::new(CollaborationDiscoveryRelayProvider::new(
            seed_profile.clone(),
        ));
        crate::provider_claims::replace_builtin(&seed_registry, "test", seed_provider)
            .await
            .expect("test provider claim");

        let (_local_registry, local_service, local_store, _local_node) = discovery_service(
            &temp.path().join("local"),
            &trusted,
            &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
            vec![seed_ticket],
        )
        .await;
        let local_profile = service_profile(&local_service, "Local", Some("local"));
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        let _ = wait_for_transport_available(&local_service, local_store.as_ref(), &local_profile)
            .await;
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                false,
                current_timestamp(),
            )
            .await
            .unwrap();

        let pause = Arc::new(WithdrawalPause::default());
        let refresh = WITHDRAWAL_PAUSE.scope(
            pause.clone(),
            local_service.refresh(local_store.as_ref(), &local_profile, current_timestamp()),
        );
        tokio::pin!(refresh);
        tokio::select! {
            _ = pause.reached.notified() => {}
            result = &mut refresh => panic!("refresh missed withdrawal settlement: {result:?}"),
        }
        local_service
            .set_enabled(
                local_store.as_ref(),
                &local_profile,
                true,
                current_timestamp(),
            )
            .await
            .unwrap();
        pause.resume.notify_one();
        let status = refresh.await.unwrap();
        assert!(
            status.enabled(),
            "Public was turned on while withdrawal was in flight"
        );
        assert!(
            status.connecting(),
            "Public stayed connecting until the listing is published again: {status:?}"
        );
        assert!(
            !status.available() || status.connecting(),
            "a finished withdrawal must not read as Public on: {status:?}"
        );
    }
}
