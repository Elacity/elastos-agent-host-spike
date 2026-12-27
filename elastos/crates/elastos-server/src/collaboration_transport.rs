//! Bounded Runtime driver for one durable collaboration core and Carrier subscription.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use elastos_runtime::provider::{
    Provider, ProviderCarrierRoute, ProviderError, ProviderInvocation, ProviderInvocationTransport,
    ProviderRegistry, ProviderTransfer, ResourceRequest, ResourceResponse,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::collaboration_carrier::{
    CollaborationCarrierSendOutcome, JoinedCollaborationNetwork, COLLABORATION_RECEIVE_BATCH_SIZE,
};
use crate::collaboration_core::{
    CollaborationCore, CollaborationTransportIngestion, DurableOutgoingMessage,
};
use crate::collaboration_presence::CollaborationPresenceProductPort;
use crate::collaboration_product::CHAT_MESSAGE_TTL_SECS;
use crate::collaboration_protocol::{
    authenticated_carrier_source_endpoint, MAX_COLLABORATION_TRANSPORT_FRAME_BYTES,
};
use crate::collaboration_rate_limit::{
    COMMUNITY_RATE_WINDOW_SECS, COMMUNITY_RECEIVES_PER_SENDER_PER_WINDOW,
};

pub(crate) struct CollaborationTransportDriver {
    core: Arc<CollaborationCore>,
    network: JoinedCollaborationNetwork,
    home_delivery: Option<SharedHomeDelivery>,
    gossip: Mutex<GossipSchedule>,
    ingested: Mutex<IngestedBatch>,
    receipts: Mutex<ReceiptQueue>,
}

/// The frames this Home already ingested from the batch the Carrier holds at
/// `cursor`. The Carrier replays that exact range until the Home acknowledges
/// it (`carrier.rs:7140-7146`), so without this record a Home that cannot
/// acknowledge would ingest those frames again on every live cycle and gossip
/// each stored acceptance receipt again with it.
///
/// Each entry names its own frame by digest, because a Carrier position
/// belongs to a topic buffer that a leave and a join recreate from position 0
/// (`carrier.rs:6957-6988`, `carrier.rs:1344-1350`). A position alone would
/// let this record hide a frame it was never counted on. The record holds one
/// batch, so it stays at or under `COLLABORATION_RECEIVE_BATCH_SIZE` digests,
/// and the acknowledged range drops it.
#[derive(Default)]
struct IngestedBatch {
    cursor: u64,
    digests: Vec<[u8; 32]>,
}

fn transport_frame_digest(frame: &[u8]) -> [u8; 32] {
    Sha256::digest(frame).into()
}

const SHARED_FAST_RETRY_WINDOW_SECS: u64 = 3;
const SHARED_CUSTODY_FAST_RETRY: Duration = Duration::from_millis(500);
const SHARED_CUSTODY_RETRY: Duration = Duration::from_secs(5);
const MAX_CUSTODY_RETRIES_PER_CYCLE: usize = 4;
/// One held receipt for each post the intake can hold.
const MAX_HELD_RECEIPTS: usize = crate::collaboration_core::MAX_PENDING_INCOMING;
const MAX_HELD_RECEIPT_BYTES: usize = 1024 * 1024;
pub(crate) const SHARED_PROVIDER: &str = "collaboration.shared";
const SHARED_OP: &str = "deliver";
const MAX_SHARED_DELIVERY_BYTES: usize = MAX_COLLABORATION_TRANSPORT_FRAME_BYTES * 6 + 2048;
// The Shared JSON payload bound plus Carrier's result envelope and newline.
pub(crate) const MAX_SHARED_CARRIER_REPLY_BYTES: usize = MAX_SHARED_DELIVERY_BYTES + 64;
const HOME_DELIVERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_SHARED_GOSSIP_RETRY: Duration = Duration::from_secs(60);
/// The ages in seconds at which a Shared post that a Home confirmed goes out
/// once more, for the Homes that were apart when the others confirmed it.
const CONFIRMED_POST_AGES: [u64; 4] = [75, 135, 195, 290];
/// A Home takes this many posts of one sender in `COMMUNITY_RATE_WINDOW_SECS`.
/// The repeats of confirmed posts leave one of these places for a new post.
const MAX_POSTS_WITH_REPEATS: usize = COMMUNITY_RECEIVES_PER_SENDER_PER_WINDOW - 1;
/// A Home holds a post that finds its sender's places taken, and loses it when
/// the post runs out first. So while a Shared post without a confirmation has
/// less than two windows to live, no repeat goes out before it.
const LAST_SECONDS_WITHOUT_REPEATS: u64 = 2 * COMMUNITY_RATE_WINDOW_SECS;

#[derive(Clone)]
struct SharedHomeDelivery {
    core: Arc<CollaborationCore>,
    presence: CollaborationPresenceProductPort,
    registry: crate::collaboration_delivery::DeliveryRegistry,
    attempts: Arc<Mutex<SharedRetrySchedule>>,
}

#[derive(Default)]
struct SharedRetrySchedule {
    attempts: HashMap<(String, String), Instant>,
    next: usize,
}

/// When each pending original last went out over gossip, and how often.
#[derive(Default)]
struct GossipSchedule {
    sent: HashMap<String, (Instant, u32)>,
    /// For each Shared post that a Home confirmed, the age from which its
    /// repeats are open. What passed before this Home started is not made up.
    open_from: HashMap<String, u64>,
    /// The Shared posts of the last `COMMUNITY_RATE_WINDOW_SECS`, also those
    /// that expired since: a Home that took one still counts it.
    recent: HashMap<String, Instant>,
}

/// The acceptance receipts this Home owes senders whose posts it holds
/// durably and whose receipt reached nobody. The post is delivered, so the
/// sender needs the confirmation and nothing else: this queue sends it again
/// without the sender re-sending the post to every Home on the topic.
///
/// The queue holds at most `MAX_HELD_RECEIPTS` posts, as many as the intake
/// itself holds, and at most `MAX_HELD_RECEIPT_BYTES` of frames. The oldest
/// entry leaves first, because its sender has had the most time to re-send.
#[derive(Default)]
struct ReceiptQueue {
    held: VecDeque<HeldReceipt>,
    bytes: usize,
}

struct HeldReceipt {
    message_hash: String,
    receipt_frame: Vec<u8>,
    /// The post this receipt confirms, as its sender signed it. The retry
    /// presents it to the same gate the first send passed.
    original_frame: Vec<u8>,
    expires_at: u64,
    last_send: Instant,
    sends: u32,
}

impl HeldReceipt {
    fn bytes(&self) -> usize {
        self.receipt_frame.len() + self.original_frame.len()
    }
}

impl ReceiptQueue {
    fn retain(&mut self, keep: impl Fn(&HeldReceipt) -> bool) {
        let mut dropped = 0;
        self.held.retain(|held| {
            if keep(held) {
                return true;
            }
            dropped += held.bytes();
            false
        });
        self.bytes = self.bytes.saturating_sub(dropped);
    }

    fn drop_oldest(&mut self) -> bool {
        match self.held.pop_front() {
            Some(held) => {
                self.bytes = self.bytes.saturating_sub(held.bytes());
                true
            }
            None => false,
        }
    }
}

/// Wait after `sends` gossip broadcasts of one original. Presence keeps the
/// slow cadence; a Shared post backs off 5, 10, 20, 40, then 60 s until a
/// Home receipt.
fn gossip_resend_interval(shared: bool, sends: u32) -> Duration {
    if !shared {
        return SHARED_CUSTODY_RETRY;
    }
    SHARED_CUSTODY_RETRY
        .saturating_mul(1 << sends.saturating_sub(1).min(4))
        .min(MAX_SHARED_GOSSIP_RETRY)
}

impl GossipSchedule {
    /// The originals that go out now: first those that no Home confirmed, each
    /// at its own times, and then, in the places they leave free, the repeats
    /// of confirmed posts. A repeat never goes out before a receipt: a Home
    /// that confirmed it would end the times of a post that nobody else has.
    /// Nor does it go out in the last seconds of such a post; it stays open and
    /// goes out after them, if it still lives.
    fn select(
        &mut self,
        pending: Vec<DurableOutgoingMessage>,
        attempted_at: Instant,
        now: u64,
    ) -> Vec<DurableOutgoingMessage> {
        // A Shared post leaves these times at its first Home receipt; direct
        // delivery keeps it pending for the other Homes.
        let (live, confirmed): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|message| !message.shared_chat() || !message.remote_acceptance_recorded());
        let window = Duration::from_secs(COMMUNITY_RATE_WINDOW_SECS);
        self.recent
            .retain(|_, last| attempted_at.duration_since(*last) < window);
        let mut known = std::mem::take(&mut self.open_from);
        for message in &confirmed {
            let hash = message.envelope_sha256();
            let open_from = known.remove(hash).unwrap_or_else(|| {
                let rest = self.recent.get(hash).map_or(Duration::ZERO, |last| {
                    SHARED_CUSTODY_RETRY.saturating_sub(attempted_at.duration_since(*last))
                });
                let age = now.saturating_sub(message.created_at());
                age.saturating_add(rest.as_secs())
            });
            self.open_from.insert(hash.to_string(), open_from);
        }
        let hashes = live
            .iter()
            .map(|message| message.envelope_sha256())
            .collect::<HashSet<_>>();
        self.sent.retain(|hash, _| hashes.contains(hash.as_str()));
        let one_ends = live.iter().any(|message| {
            let age = now.saturating_sub(message.created_at());
            message.shared_chat() && age + LAST_SECONDS_WITHOUT_REPEATS > CHAT_MESSAGE_TTL_SECS
        });
        let mut shared = 0;
        let mut selected = live
            .into_iter()
            .filter(|message| {
                if message.shared_chat() && shared == MAX_CUSTODY_RETRIES_PER_CYCLE {
                    return false;
                }
                let due = self
                    .sent
                    .get(message.envelope_sha256())
                    .is_none_or(|(last, sends)| {
                        attempted_at.duration_since(*last)
                            >= gossip_resend_interval(message.shared_chat(), *sends)
                    });
                shared += usize::from(due && message.shared_chat());
                due
            })
            .collect::<Vec<_>>();
        let free = if one_ends {
            0
        } else {
            MAX_CUSTODY_RETRIES_PER_CYCLE
                .min(MAX_POSTS_WITH_REPEATS.saturating_sub(self.recent.len()))
                .saturating_sub(shared)
        };
        let repeats = confirmed.into_iter().filter(|message| {
            let hash = message.envelope_sha256();
            let age = now.saturating_sub(message.created_at());
            CONFIRMED_POST_AGES
                .iter()
                .any(|due| (self.open_from[hash]..=age).contains(due))
                && self
                    .recent
                    .get(hash)
                    .is_none_or(|last| attempted_at.duration_since(*last) >= SHARED_CUSTODY_RETRY)
        });
        selected.extend(repeats.take(free));
        selected
    }

    /// A repeat of a confirmed post moves none of the published times.
    fn attempted(&mut self, message: &DurableOutgoingMessage, attempted_at: Instant) {
        let hash = message.envelope_sha256();
        if message.shared_chat() {
            self.recent.insert(hash.to_string(), attempted_at);
            if message.remote_acceptance_recorded() {
                return;
            }
        }
        let entry = self
            .sent
            .entry(hash.to_string())
            .or_insert((attempted_at, 0));
        *entry = (attempted_at, entry.1.saturating_add(1));
    }

    /// A neighbour took this broadcast. Only then is the repeat of a confirmed
    /// post used up.
    fn taken(&mut self, message: &DurableOutgoingMessage, now: u64) {
        if let Some(open_from) = self.open_from.get_mut(message.envelope_sha256()) {
            let age = now.saturating_sub(message.created_at());
            *open_from = age.saturating_add(1).max(*open_from);
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SharedDeliveryRequest {
    op: String,
    frame: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SharedDeliveryResponse {
    receipt: String,
}

#[async_trait::async_trait]
impl Provider for SharedHomeDelivery {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "Shared delivery is Runtime-owned".to_string(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        Vec::new()
    }
    fn name(&self) -> &'static str {
        SHARED_PROVIDER
    }

    async fn send_raw(
        &self,
        value: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        self.receive(value, now_secs())
            .map_err(|_| ProviderError::Provider("Shared Home delivery was refused".to_string()))
    }
}

impl SharedHomeDelivery {
    fn receive(&self, value: &serde_json::Value, now: u64) -> anyhow::Result<serde_json::Value> {
        if serde_json::to_vec(value)?.len() > MAX_SHARED_DELIVERY_BYTES {
            anyhow::bail!("Shared delivery exceeds its byte bound");
        }
        let mut value = value.clone();
        let object = value
            .as_object_mut()
            .context("Shared delivery must be an object")?;
        let invocation = object
            .remove("_runtime_invocation")
            .context("Shared invocation is missing")?;
        let invocation = invocation
            .as_object()
            .context("Shared invocation is invalid")?;
        let capability = format!("provider:{SHARED_PROVIDER}->{SHARED_PROVIDER}:{SHARED_OP}");
        for (field, expected) in [
            ("schema", "elastos.provider.invocation/v1"),
            ("source", SHARED_PROVIDER),
            ("target", SHARED_PROVIDER),
            ("op", SHARED_OP),
            ("capability", capability.as_str()),
            ("transport", "carrier-provider-plane"),
            ("transfer", "json"),
        ] {
            if invocation.get(field).and_then(serde_json::Value::as_str) != Some(expected) {
                anyhow::bail!("Shared invocation is invalid");
            }
        }
        let source = authenticated_carrier_source_endpoint(invocation.get("carrier"))?;
        let request: SharedDeliveryRequest = serde_json::from_value(value)?;
        if request.op != SHARED_OP {
            anyhow::bail!("Shared operation is invalid");
        }
        let receipt = self
            .core
            .accept_home_chat(request.frame.as_bytes(), &source, now)?;
        Ok(serde_json::to_value(SharedDeliveryResponse {
            receipt: String::from_utf8(receipt)?,
        })?)
    }

    async fn retry_once(&self, now: u64) -> anyhow::Result<CollaborationOutgoingRetrySummary> {
        let pending = self
            .core
            .pending_outgoing(now)?
            .into_iter()
            .filter(|message| message.shared_chat())
            .collect::<Vec<_>>();
        let peers = self.presence.history_participants(now)?;
        let local = self.core.local_device_did();
        if self.core.is_bootstrap_endpoint(&local) {
            return Ok(CollaborationOutgoingRetrySummary::default());
        }
        let peers = peers
            .into_iter()
            .filter(|peer| {
                peer.endpoint_did != local && !self.core.is_bootstrap_endpoint(&peer.endpoint_did)
            })
            .collect::<Vec<_>>();
        let mut plan = Vec::new();
        let attempted_at = Instant::now();
        {
            let mut schedule = self
                .attempts
                .lock()
                .map_err(|_| anyhow::anyhow!("Shared retry schedule lock poisoned"))?;
            let live_messages = pending
                .iter()
                .map(|message| message.envelope_sha256())
                .collect::<HashSet<_>>();
            let live_peers = peers
                .iter()
                .map(|peer| peer.endpoint_did.as_str())
                .collect::<HashSet<_>>();
            schedule.attempts.retain(|(hash, peer), _| {
                live_messages.contains(hash.as_str()) && live_peers.contains(peer.as_str())
            });
            let slots = pending.len() * peers.len();
            if slots == 0 {
                schedule.next = 0;
            }
            for _ in 0..slots {
                let index = schedule.next % slots;
                schedule.next = (index + 1) % slots;
                let message = &pending[index / peers.len()];
                let peer = &peers[index % peers.len()].endpoint_did;
                if message.accepted_by(peer) {
                    continue;
                }
                let key = (message.envelope_sha256().to_string(), peer.clone());
                let interval =
                    if now.saturating_sub(message.created_at()) < SHARED_FAST_RETRY_WINDOW_SECS {
                        SHARED_CUSTODY_FAST_RETRY
                    } else {
                        SHARED_CUSTODY_RETRY
                    };
                if schedule
                    .attempts
                    .get(&key)
                    .is_some_and(|last| attempted_at.duration_since(*last) < interval)
                {
                    continue;
                }
                schedule.attempts.insert(key.clone(), attempted_at);
                plan.push((key, message));
                if plan.len() == MAX_CUSTODY_RETRIES_PER_CYCLE {
                    break;
                }
            }
        }
        let mut summary = CollaborationOutgoingRetrySummary::default();
        // Every call has an independent deadline. The original is idempotent:
        // a lost reply leaves it pending and a retry returns its durable receipt.
        let mut deliveries = tokio::task::JoinSet::new();
        for ((message_hash, peer), message) in plan {
            self.core.community_membership().require_joined()?;
            summary.attempted += 1;
            let service = self.clone();
            let frame = String::from_utf8(
                self.core
                    .prepare_transport_frame(message.envelope_bytes())?,
            )?;
            deliveries.spawn(async move {
                let response = tokio::time::timeout(
                    HOME_DELIVERY_TIMEOUT,
                    service.registry.invoke_provider(ProviderInvocation {
                        source: SHARED_PROVIDER.to_string(),
                        target: SHARED_PROVIDER.to_string(),
                        op: SHARED_OP.to_string(),
                        request: serde_json::to_value(SharedDeliveryRequest {
                            op: SHARED_OP.to_string(),
                            frame,
                        })?,
                        transfer: ProviderTransfer::Json,
                        range: None,
                        progress: None,
                        transport: ProviderInvocationTransport::Carrier(
                            ProviderCarrierRoute::PeerDid {
                                peer_did: peer.clone(),
                                timeout_ms: Some(HOME_DELIVERY_TIMEOUT.as_millis() as u64),
                                reply_wait_ms: None,
                            },
                        ),
                    }),
                )
                .await
                .context("Shared Home delivery timed out")??;
                let mut response = response;
                if let Some(object) = response.as_object_mut() {
                    object.remove("_runtime_transfer");
                }
                if serde_json::to_vec(&response)?.len() > MAX_SHARED_DELIVERY_BYTES {
                    anyhow::bail!("Shared receipt exceeds its byte bound");
                }
                let response: SharedDeliveryResponse = serde_json::from_value(response)?;
                service.core.record_home_chat_acceptance(
                    response.receipt.as_bytes(),
                    &message_hash,
                    &peer,
                    now,
                )?;
                Ok::<(), anyhow::Error>(())
            });
        }
        while let Some(result) = deliveries.join_next().await {
            if matches!(result, Ok(Ok(()))) {
                summary.remote_broadcasts += 1;
            } else {
                summary.send_failures += 1;
            }
        }
        Ok(summary)
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CollaborationOutgoingRetrySummary {
    pub(crate) attempted: usize,
    pub(crate) remote_broadcasts: usize,
    pub(crate) local_only_buffered: usize,
    pub(crate) send_failures: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CollaborationIncomingOnceSummary {
    pub(crate) carrier_rejected_frames: usize,
    pub(crate) deterministic_rejections: usize,
    pub(crate) incoming_acceptances: usize,
    pub(crate) remote_acceptances: usize,
    pub(crate) acceptance_receipt_broadcasts: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CollaborationIncomingOnceOutcome {
    Acknowledged(CollaborationIncomingOnceSummary),
    RetryRequired(CollaborationIncomingOnceSummary),
}

impl CollaborationTransportDriver {
    pub(crate) fn new(core: Arc<CollaborationCore>, network: JoinedCollaborationNetwork) -> Self {
        Self {
            core,
            network,
            home_delivery: None,
            gossip: Mutex::new(GossipSchedule::default()),
            ingested: Mutex::new(IngestedBatch::default()),
            receipts: Mutex::new(ReceiptQueue::default()),
        }
    }

    pub(crate) async fn with_home_delivery(
        mut self,
        presence: CollaborationPresenceProductPort,
        registry: Arc<ProviderRegistry>,
    ) -> anyhow::Result<Self> {
        let delivery = SharedHomeDelivery {
            core: self.core.clone(),
            presence,
            registry: crate::collaboration_delivery::DeliveryRegistry::new(&registry),
            attempts: Arc::new(Mutex::new(SharedRetrySchedule::default())),
        };
        registry
            .register_runtime_provider_target(SHARED_PROVIDER, Arc::new(delivery.clone()))
            .await?;
        self.home_delivery = Some(delivery);
        Ok(self)
    }

    pub(crate) fn community_link(
        &self,
    ) -> &crate::collaboration_carrier::JoinedCollaborationNetwork {
        &self.network
    }

    pub(crate) async fn retry_outgoing_once(
        &self,
        now: u64,
    ) -> anyhow::Result<CollaborationOutgoingRetrySummary> {
        let gossip = async {
            match tokio::time::timeout(SHARED_CUSTODY_FAST_RETRY, self.retry_gossip_once(now)).await
            {
                Ok(result) => result,
                Err(_) => Ok(CollaborationOutgoingRetrySummary {
                    send_failures: 1,
                    ..CollaborationOutgoingRetrySummary::default()
                }),
            }
        };
        let homes = async {
            match &self.home_delivery {
                Some(delivery) if self.core.community_membership().joined() => {
                    delivery.retry_once(now).await
                }
                _ => Ok(CollaborationOutgoingRetrySummary::default()),
            }
        };
        // A gossip response cannot hold a Home attempt back. Both
        // branches remain owned by this existing worker future and cancel with it.
        let (gossip, homes) = tokio::join!(gossip, homes);
        let mut summary = gossip?;
        let homes = homes?;
        summary.attempted += homes.attempted;
        summary.remote_broadcasts += homes.remote_broadcasts;
        summary.send_failures += homes.send_failures;
        // The owed receipts follow the originals on the same Carrier link, so
        // one send waits for the one before it.
        let receipts = self.retry_receipts_once(now).await?;
        summary.attempted += receipts.attempted;
        summary.remote_broadcasts += receipts.remote_broadcasts;
        summary.local_only_buffered += receipts.local_only_buffered;
        summary.send_failures += receipts.send_failures;
        Ok(summary)
    }

    /// Sends the acceptance receipts that reached nobody again. Each one waits
    /// 5, 10, 20, 40 and then 60 s between sends and leaves the queue when its
    /// post expires, so a sender learns its post arrived without re-sending
    /// the post itself. One live cycle sends at most
    /// `MAX_CUSTODY_RETRIES_PER_CYCLE` of them, the bound a pending original
    /// already uses.
    async fn retry_receipts_once(
        &self,
        now: u64,
    ) -> anyhow::Result<CollaborationOutgoingRetrySummary> {
        if !self.core.community_membership().joined() {
            return Ok(CollaborationOutgoingRetrySummary::default());
        }
        let attempted_at = Instant::now();
        let due = {
            let mut queue = self
                .receipts
                .lock()
                .map_err(|_| anyhow::anyhow!("held receipt lock poisoned"))?;
            queue.retain(|held| now < held.expires_at);
            let mut due = Vec::new();
            for held in queue.held.iter_mut() {
                if due.len() == MAX_CUSTODY_RETRIES_PER_CYCLE {
                    break;
                }
                if attempted_at.duration_since(held.last_send)
                    < gossip_resend_interval(true, held.sends)
                {
                    continue;
                }
                held.last_send = attempted_at;
                held.sends = held.sends.saturating_add(1);
                due.push((
                    held.message_hash.clone(),
                    held.receipt_frame.clone(),
                    held.original_frame.clone(),
                ));
            }
            due
        };
        let mut summary = CollaborationOutgoingRetrySummary::default();
        for (message_hash, receipt_frame, original_frame) in due {
            self.core.community_membership().require_joined()?;
            summary.attempted += 1;
            match self
                .network
                .send_gossip(&self.core, &receipt_frame, Some(&original_frame))
                .await
            {
                Ok(CollaborationCarrierSendOutcome::RemoteBroadcast { .. }) => {
                    summary.remote_broadcasts += 1;
                    self.release_receipt(&message_hash)?;
                }
                Ok(CollaborationCarrierSendOutcome::LocalOnlyBuffered) => {
                    summary.local_only_buffered += 1;
                }
                Err(_) => {
                    summary.send_failures += 1;
                }
            }
        }
        Ok(summary)
    }

    /// Keeps the receipt for a post this Home holds durably and whose receipt
    /// reached nobody.
    fn hold_receipt(
        &self,
        message_hash: &str,
        receipt_frame: &[u8],
        original_frame: &[u8],
        expires_at: u64,
    ) -> anyhow::Result<()> {
        let held = HeldReceipt {
            message_hash: message_hash.to_string(),
            receipt_frame: receipt_frame.to_vec(),
            original_frame: original_frame.to_vec(),
            expires_at,
            last_send: Instant::now(),
            sends: 1,
        };
        let mut queue = self
            .receipts
            .lock()
            .map_err(|_| anyhow::anyhow!("held receipt lock poisoned"))?;
        queue.retain(|entry| entry.message_hash != held.message_hash);
        while queue.held.len() >= MAX_HELD_RECEIPTS
            || queue.bytes.saturating_add(held.bytes()) > MAX_HELD_RECEIPT_BYTES
        {
            if !queue.drop_oldest() {
                break;
            }
        }
        queue.bytes = queue.bytes.saturating_add(held.bytes());
        queue.held.push_back(held);
        Ok(())
    }

    /// Forgets a receipt a neighbour took, so it never goes out twice.
    fn release_receipt(&self, message_hash: &str) -> anyhow::Result<()> {
        self.receipts
            .lock()
            .map_err(|_| anyhow::anyhow!("held receipt lock poisoned"))?
            .retain(|held| held.message_hash != message_hash);
        Ok(())
    }

    /// Broadcasts each pending original at once, then resends it until a
    /// receipt settles it: Presence every 5 s, a Shared post with back-off
    /// (`gossip_resend_interval`). Gossip reaches Homes that no presence or
    /// Discovery lists and no direct dial reaches. A bootstrap node only
    /// forwards and sends nothing. A receipt says that one Home has the post;
    /// for the others it goes out again at `CONFIRMED_POST_AGES`.
    async fn retry_gossip_once(
        &self,
        now: u64,
    ) -> anyhow::Result<CollaborationOutgoingRetrySummary> {
        if !self.core.community_membership().joined()
            || self
                .core
                .is_bootstrap_endpoint(&self.core.local_device_did())
        {
            return Ok(CollaborationOutgoingRetrySummary::default());
        }
        let attempted_at = Instant::now();
        let selected = {
            let mut schedule = self
                .gossip
                .lock()
                .map_err(|_| anyhow::anyhow!("gossip schedule lock poisoned"))?;
            schedule.select(self.core.pending_outgoing(now)?, attempted_at, now)
        };
        let mut summary = CollaborationOutgoingRetrySummary::default();
        for outgoing in selected {
            self.core.community_membership().require_joined()?;
            // Every own-presence send presents the grant to the live manager.
            // A driver without the Runtime's port has no authority to send it.
            if let Some((principal_id, profile_did)) = outgoing.presence_sender() {
                let Some(delivery) = &self.home_delivery else {
                    self.core.retire_outgoing_presence(principal_id)?;
                    continue;
                };
                if !delivery
                    .presence
                    .own_presence_effect_usable(outgoing.envelope_sha256(), profile_did, now)
                    .await?
                {
                    continue;
                }
            }
            // Recorded per send, so a cycle cut short leaves the rest due.
            {
                let mut schedule = self
                    .gossip
                    .lock()
                    .map_err(|_| anyhow::anyhow!("gossip schedule lock poisoned"))?;
                schedule.attempted(&outgoing, attempted_at);
            }
            let frame = self
                .core
                .prepare_transport_frame(outgoing.envelope_bytes())?;
            // No await separates this queue admission from Carrier dispatch.
            // Revocation can complete while an earlier selected send waits.
            if outgoing.presence_sender().is_some()
                && !self
                    .core
                    .pending_outgoing_contains(outgoing.envelope_sha256(), now)?
            {
                continue;
            }
            summary.attempted += 1;
            match self.network.send_gossip(&self.core, &frame, None).await {
                Ok(CollaborationCarrierSendOutcome::RemoteBroadcast { .. }) => {
                    summary.remote_broadcasts += 1;
                    self.gossip
                        .lock()
                        .map_err(|_| anyhow::anyhow!("gossip schedule lock poisoned"))?
                        .taken(&outgoing, now);
                }
                Ok(CollaborationCarrierSendOutcome::LocalOnlyBuffered) => {
                    summary.local_only_buffered += 1;
                }
                Err(_) => {
                    summary.send_failures += 1;
                }
            }
        }
        Ok(summary)
    }

    pub(crate) async fn process_incoming_once(
        &self,
        now: u64,
    ) -> anyhow::Result<CollaborationIncomingOnceOutcome> {
        let mut summary = CollaborationIncomingOnceSummary::default();
        if !self.core.community_membership().joined() {
            return Ok(CollaborationIncomingOnceOutcome::Acknowledged(summary));
        }

        // Frames this Home refused under a per-sender limit come first. Their
        // senders may never resend them, so this Home owns the retry.
        let mut held = self.core.take_held_frames(now).into_iter();
        while let Some(frame) = held.next() {
            if !self.ingest_frame(frame.frame(), now, &mut summary).await {
                self.core
                    .restore_held_frames(std::iter::once(frame).chain(held).collect());
                return Ok(CollaborationIncomingOnceOutcome::RetryRequired(summary));
            }
            self.core.complete_held_frame(frame);
        }

        let batch = self.network.peek().await?;
        if !self.core.community_membership().joined() {
            return Ok(CollaborationIncomingOnceOutcome::RetryRequired(summary));
        }
        summary.carrier_rejected_frames = batch.rejected_frames();
        let ingested = self.ingested_frames(batch.cursor(), batch.envelopes())?;
        for (position, envelope) in batch.envelopes().iter().enumerate().skip(ingested) {
            if !self.core.community_membership().joined() {
                return Ok(CollaborationIncomingOnceOutcome::RetryRequired(summary));
            }
            if !self.ingest_frame(envelope, now, &mut summary).await {
                return Ok(CollaborationIncomingOnceOutcome::RetryRequired(summary));
            }
            self.record_ingested_frame(batch.cursor(), position, envelope)?;
        }

        match self.network.ack(&batch).await {
            Ok(()) => {
                self.forget_ingested_frames()?;
                Ok(CollaborationIncomingOnceOutcome::Acknowledged(summary))
            }
            Err(_) => Ok(CollaborationIncomingOnceOutcome::RetryRequired(summary)),
        }
    }

    /// How many frames at the front of this batch the record already names.
    /// The count stops at the first frame the record does not name, so a
    /// Carrier position that now carries another frame earns its own
    /// ingestion, and a sender's genuine re-send at a new position does too.
    fn ingested_frames(&self, cursor: u64, envelopes: &[Vec<u8>]) -> anyhow::Result<usize> {
        let ingested = self
            .ingested
            .lock()
            .map_err(|_| anyhow::anyhow!("ingested batch lock poisoned"))?;
        if ingested.cursor != cursor {
            return Ok(0);
        }
        Ok(envelopes
            .iter()
            .zip(ingested.digests.iter())
            .take_while(|(envelope, digest)| transport_frame_digest(envelope) == **digest)
            .count())
    }

    /// Names the frame at `position` of the batch at `cursor` as ingested.
    fn record_ingested_frame(
        &self,
        cursor: u64,
        position: usize,
        frame: &[u8],
    ) -> anyhow::Result<()> {
        let mut ingested = self
            .ingested
            .lock()
            .map_err(|_| anyhow::anyhow!("ingested batch lock poisoned"))?;
        if ingested.cursor != cursor {
            *ingested = IngestedBatch {
                cursor,
                digests: Vec::new(),
            };
        }
        ingested.digests.truncate(position);
        if ingested.digests.len() == position && position < COLLABORATION_RECEIVE_BATCH_SIZE {
            ingested.digests.push(transport_frame_digest(frame));
        }
        Ok(())
    }

    /// Drops the record once the Carrier accepts the range. The Carrier never
    /// replays an acknowledged range, so the record has nothing left to say,
    /// and a later range at the same position starts from nothing.
    fn forget_ingested_frames(&self) -> anyhow::Result<()> {
        *self
            .ingested
            .lock()
            .map_err(|_| anyhow::anyhow!("ingested batch lock poisoned"))? =
            IngestedBatch::default();
        Ok(())
    }

    /// Ingests one frame and sends its receipt. Returns false when the frame
    /// is not ingested and the cycle must retry it later.
    async fn ingest_frame(
        &self,
        frame: &[u8],
        now: u64,
        summary: &mut CollaborationIncomingOnceSummary,
    ) -> bool {
        match self.core.allows_gossip_frame(frame) {
            Ok(true) => {}
            Ok(false) => {
                summary.deterministic_rejections += 1;
                return true;
            }
            Err(_) => return false,
        }
        match self.core.ingest_transport_frame(frame, now) {
            Err(_) => false,
            Ok(CollaborationTransportIngestion::Rejected(_)) => {
                summary.deterministic_rejections += 1;
                true
            }
            Ok(CollaborationTransportIngestion::RemoteAcceptance(_)) => {
                summary.remote_acceptances += 1;
                true
            }
            Ok(CollaborationTransportIngestion::Incoming(accepted)) => {
                summary.incoming_acceptances += 1;
                let Ok(receipt_frame) = self
                    .core
                    .prepare_transport_frame(accepted.acceptance_receipt_bytes())
                else {
                    return false;
                };
                match self
                    .network
                    .send_gossip(&self.core, &receipt_frame, Some(frame))
                    .await
                {
                    Ok(CollaborationCarrierSendOutcome::RemoteBroadcast { .. }) => {
                        summary.acceptance_receipt_broadcasts += 1;
                        if self.release_receipt(accepted.message_hash()).is_err() {
                            return false;
                        }
                    }
                    // The acceptance is durable, so this frame is ingested.
                    // This Home owes the sender the confirmation and keeps the
                    // receipt until it goes out or the post expires.
                    Ok(CollaborationCarrierSendOutcome::LocalOnlyBuffered) | Err(_) => {
                        if self
                            .hold_receipt(
                                accepted.message_hash(),
                                &receipt_frame,
                                frame,
                                accepted.message_expires_at(),
                            )
                            .is_err()
                        {
                            return false;
                        }
                    }
                }
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collaboration_carrier::join_collaboration_network;
    #[cfg(unix)]
    use crate::collaboration_core::WriteFault;
    use crate::collaboration_default_conversation::{
        canonical_default_conversation_grant_bytes, verify_default_conversation_grant,
        DefaultConversationAdmissionPolicy, DefaultConversationGrant,
        VerifiedDefaultConversationGrant, DEFAULT_CONVERSATION_GRANT_SCHEMA_V1,
    };
    #[cfg(unix)]
    use crate::collaboration_device_authority::DefaultConversationDeviceAuthority;
    use crate::collaboration_network::{
        canonical_collaboration_network_profile_payload_bytes,
        validate_collaboration_network_profile, CollaborationNetworkProfile,
        CollaborationNetworkProfileMode, DefaultConversationGrantDescriptor,
        SignedCollaborationNetworkProfile, VerifiedCollaborationNetworkProfile,
        COLLABORATION_NETWORK_PROFILE_SCHEMA, COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
    };
    #[cfg(unix)]
    use crate::collaboration_presence_grant::PresenceDecision;
    #[cfg(unix)]
    use crate::collaboration_protocol::sign_collaboration_transport_frame;
    use crate::collaboration_rate_limit::{
        HeldFrame, HeldFrames, HoldOutcome, ProfileRateLimiter, COMMUNITY_SENDS_PER_WINDOW,
    };
    #[cfg(unix)]
    use crate::esp_binding::{esp_request_binding, EspRequestBinding};
    #[cfg(unix)]
    use elastos_common::collaboration_protocol::SignedCollaborationMessage;
    #[cfg(unix)]
    use elastos_common::collaboration_protocol::{
        canonical_collaboration_message_bytes, canonical_signed_collaboration_message_bytes,
        collaboration_message_envelope_sha256, COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
    };
    #[cfg(unix)]
    use elastos_runtime::provider::ProviderCarrierInvoker;
    use elastos_runtime::signature::{generate_keypair, SigningKey};
    use sha2::{Digest, Sha256};
    #[cfg(unix)]
    use std::collections::BTreeMap;
    use std::collections::VecDeque;
    #[cfg(unix)]
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::{AtomicBool, Ordering};
    const NETWORK: &str = "collaboration-transport-test";
    const CONVERSATION: &str = "default-conversation";
    const SERVICE: &str = "chat";
    const OPERATION_CAPSULE: &str = "chat-room";
    const NOW: u64 = 1_800_000_000;
    const TTL: u64 = 300;

    struct FakeCarrier {
        requests: Mutex<Vec<serde_json::Value>>,
        replies: Mutex<VecDeque<Result<serde_json::Value, ProviderError>>>,
        blocked_metadata: AtomicBool,
        send_barrier: Mutex<Option<Arc<tokio::sync::Barrier>>>,
        durable_incoming_before_send: Mutex<Option<Arc<CollaborationCore>>>,
    }
    impl FakeCarrier {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                requests: Mutex::new(Vec::new()),
                replies: Mutex::new(VecDeque::new()),
                blocked_metadata: AtomicBool::new(false),
                send_barrier: Mutex::new(None),
                durable_incoming_before_send: Mutex::new(None),
            })
        }
        fn push(&self, replies: impl IntoIterator<Item = serde_json::Value>) {
            self.replies
                .lock()
                .unwrap()
                .extend(replies.into_iter().map(Ok));
        }
        #[cfg(unix)]
        fn push_failure(&self, message: &str) {
            self.replies
                .lock()
                .unwrap()
                .push_back(Err(ProviderError::Unavailable(message.to_string())));
        }
        #[cfg(unix)]
        fn observe_durable_incoming_before_send(&self, core: Arc<CollaborationCore>) {
            *self.durable_incoming_before_send.lock().unwrap() = Some(core);
        }
        /// Drops the replies one cycle scripted but did not use, so the next
        /// cycle starts from its own script.
        #[cfg(unix)]
        fn drain_replies(&self) {
            self.replies.lock().unwrap().clear();
        }
        fn requests(&self) -> Vec<serde_json::Value> {
            self.requests.lock().unwrap().clone()
        }
    }
    #[async_trait::async_trait]
    impl Provider for FakeCarrier {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            unreachable!()
        }
        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }
        fn name(&self) -> &'static str {
            "test-carrier"
        }
        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.requests.lock().unwrap().push(request.clone());
            if request["op"] == "gossip_send" {
                if let Some(core) = self.durable_incoming_before_send.lock().unwrap().as_ref() {
                    let summary = core.summary().unwrap();
                    assert_eq!(
                        summary.pending_product_handoffs + summary.replay_tombstones,
                        1,
                        "the receipt is sent only after acceptance is durable"
                    );
                }
            }
            let barrier = if request["op"] == "gossip_send" {
                self.send_barrier.lock().unwrap().take()
            } else {
                None
            };
            if let Some(barrier) = barrier {
                barrier.wait().await;
                barrier.wait().await;
            }
            if request["op"] == "gossip_send" && self.blocked_metadata.load(Ordering::SeqCst) {
                return std::future::pending().await;
            }
            if request["op"] == "gossip_join_exact" {
                return Ok(serde_json::json!({"status":"ok","data":{"topic":request["topic"]}}));
            }
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(ProviderError::Unavailable("offline".to_string())))
        }
    }
    fn peek(cursor: u64, next: u64, frames: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({"status":"ok", "data":{
            "scanned":frames.len(), "messages":frames, "limit":32,
            "cursor":cursor, "next_cursor":next,
        }})
    }

    fn ack(cursor: u64, next: u64) -> serde_json::Value {
        serde_json::json!({"status":"ok", "data":{
            "cursor":cursor, "next_cursor":next, "advanced":cursor != next,
        }})
    }

    #[cfg(unix)]
    fn gossip(frame: &[u8]) -> serde_json::Value {
        serde_json::json!({"content":std::str::from_utf8(frame).unwrap()})
    }

    fn request_ops(carrier: &FakeCarrier) -> Vec<String> {
        carrier
            .requests()
            .iter()
            .map(|request| request["op"].as_str().unwrap().to_string())
            .collect()
    }

    struct Fixture {
        _temp: tempfile::TempDir,
        data_root: std::path::PathBuf,
        profile: VerifiedCollaborationNetworkProfile,
        grant: VerifiedDefaultConversationGrant,
        device_key: SigningKey,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let data_root = temp.path().join("data");
            std::fs::create_dir(&data_root).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&data_root, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            let grant_bytes =
                canonical_default_conversation_grant_bytes(&DefaultConversationGrant {
                    schema: DEFAULT_CONVERSATION_GRANT_SCHEMA_V1.to_string(),
                    network_id: NETWORK.to_string(),
                    conversation_id: CONVERSATION.to_string(),
                    sender_service: SERVICE.to_string(),
                    admission_policy: DefaultConversationAdmissionPolicy::ProfileScopedSigner,
                })
                .unwrap();
            let (profile_signer, _) = generate_keypair();
            let profile =
                verified_profile(&profile_signer, raw_sha256_cid(&grant_bytes), Vec::new());
            let grant = verify_default_conversation_grant(&profile, &grant_bytes).unwrap();
            let (device_key, _) = generate_keypair();
            Self {
                _temp: temp,
                data_root,
                profile,
                grant,
                device_key,
            }
        }

        fn core(&self) -> Arc<CollaborationCore> {
            Arc::new(
                CollaborationCore::new(
                    &self.data_root,
                    self.device_key.clone(),
                    self.profile.clone(),
                    self.grant.clone(),
                    OPERATION_CAPSULE,
                )
                .unwrap(),
            )
        }

        #[cfg(unix)]
        fn authority(&self, key: SigningKey) -> DefaultConversationDeviceAuthority {
            DefaultConversationDeviceAuthority::new(key, self.profile.clone(), self.grant.clone())
                .unwrap()
        }

        async fn driver(
            &self,
            core: Arc<CollaborationCore>,
            carrier: Arc<dyn Provider>,
        ) -> CollaborationTransportDriver {
            let joined = join_collaboration_network(carrier, &self.profile)
                .await
                .unwrap();
            CollaborationTransportDriver::new(core, joined)
        }
    }

    fn raw_sha256_cid(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let multihash = cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap();
        cid::Cid::new_v1(0x55, multihash).to_string()
    }

    fn verified_profile(
        signing_key: &SigningKey,
        grant_cid: String,
        bootstrap_peers: Vec<crate::collaboration_network::CollaborationBootstrapPeer>,
    ) -> VerifiedCollaborationNetworkProfile {
        let signer_did = crate::crypto::encode_signing_key_did(signing_key);
        let payload = CollaborationNetworkProfile {
            schema: COLLABORATION_NETWORK_PROFILE_SCHEMA.to_string(),
            network_id: NETWORK.to_string(),
            revision: 1,
            previous_profile_sha256: None,
            signer_did: signer_did.clone(),
            bootstrap_peers,
            default_conversation: Some(DefaultConversationGrantDescriptor { grant_cid }),
        };
        let payload_bytes =
            canonical_collaboration_network_profile_payload_bytes(&payload).unwrap();
        let (signature, envelope_signer) = crate::crypto::domain_separated_sign(
            signing_key,
            COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
            &payload_bytes,
        );
        let bytes = serde_json::to_vec(
            &serde_json::to_value(SignedCollaborationNetworkProfile {
                payload,
                signature,
                signer_did: envelope_signer,
            })
            .unwrap(),
        )
        .unwrap();
        match validate_collaboration_network_profile(Some(&bytes), NETWORK, &[signer_did], None)
            .unwrap()
        {
            CollaborationNetworkProfileMode::Configured(profile) => profile,
            CollaborationNetworkProfileMode::Isolated => panic!("expected configured profile"),
        }
    }

    #[cfg(unix)]
    fn operation(
        profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
        request_id: &str,
        payload_type: &str,
        payload: &serde_json::Value,
        ttl_secs: u64,
    ) -> EspRequestBinding {
        let payload =
            crate::collaboration_default_conversation::profile_authenticated_conversation_payload(
                profile,
                payload.clone(),
            )
            .unwrap();
        let intent = serde_json::json!({
            "payload_type": payload_type,
            "payload": payload,
            "ttl_secs": ttl_secs,
        });
        esp_request_binding(
            request_id,
            "runtime-principal",
            OPERATION_CAPSULE,
            Some("elastos.chat.room"),
            "message.send",
            ["elastos://chat/message".to_string()],
            &intent,
        )
    }

    #[cfg(unix)]
    fn prepare_outgoing(
        core: &CollaborationCore,
        request_id: &str,
        payload: serde_json::Value,
    ) -> crate::collaboration_core::DurableOutgoingMessage {
        prepare_post(core, &generate_keypair().0, request_id, payload, NOW)
    }

    #[cfg(unix)]
    fn prepare_post(
        core: &CollaborationCore,
        profile_key: &SigningKey,
        request_id: &str,
        payload: serde_json::Value,
        written: u64,
    ) -> crate::collaboration_core::DurableOutgoingMessage {
        let payload_type = "elastos.chat.message/v1";
        let profile = crate::collaboration_profile_authority::signed_profile_document_for_test(
            profile_key,
            "Local Profile",
            None,
            1,
            None,
            NOW,
            vec![core.test_local_device_did()],
        )
        .unwrap();
        core.prepare_profile_outgoing(
            operation(&profile, request_id, payload_type, &payload, TTL),
            &profile,
            payload_type,
            payload,
            written,
            TTL,
        )
        .unwrap()
    }

    #[cfg(unix)]
    fn remote_message(fixture: &Fixture, key: SigningKey, content: &str) -> (SigningKey, Vec<u8>) {
        let authority = fixture.authority(key.clone());
        let prepared = authority
            .prepare_outgoing(
                SERVICE,
                "elastos.chat.message/v1",
                serde_json::json!({"body": content}),
                NOW,
                TTL,
            )
            .unwrap();
        (key, prepared.envelope_bytes().to_vec())
    }

    #[cfg(unix)]
    fn prepare_metadata(
        fixture: &Fixture,
        core: &CollaborationCore,
        request_id: &str,
    ) -> crate::collaboration_core::DurableOutgoingMessage {
        let profile = fixture
            .authority(fixture.device_key.clone())
            .sender_profile_for_test()
            .unwrap();
        let kind = crate::collaboration_presence::PRESENCE_PAYLOAD_TYPE;
        core.prepare_profile_outgoing(
            operation(&profile, request_id, kind, &serde_json::json!({}), 45),
            &profile,
            kind,
            serde_json::json!({}),
            NOW,
            45,
        )
        .unwrap()
    }

    #[cfg(unix)]
    const PRESENCE_PRINCIPAL: &str = "runtime-principal";

    /// A presence port whose person has granted "Always", as on a Home.
    #[cfg(unix)]
    async fn granted_presence_port(
        fixture: &Fixture,
        core: Arc<CollaborationCore>,
    ) -> (
        CollaborationPresenceProductPort,
        Arc<crate::collaboration_presence_grant::PresenceAuthority>,
    ) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fixture.data_root, std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        if crate::auth::stored_principal_record(&fixture.data_root, PRESENCE_PRINCIPAL)
            .unwrap()
            .is_none()
        {
            crate::auth::store_test_human_principal(&fixture.data_root, PRESENCE_PRINCIPAL);
        }
        crate::auth::store_test_principal_root_protection(&fixture.data_root, PRESENCE_PRINCIPAL);
        let mut seed = fixture.device_key.to_bytes();
        seed[0] ^= 0xa5;
        seed[31] ^= 0x5a;
        let key = SigningKey::from_bytes(&seed);
        let profile = fixture
            .authority(fixture.device_key.clone())
            .sender_profile_for_test()
            .unwrap();
        crate::collaboration_presence_grant::store_test_profile(
            &fixture.data_root,
            PRESENCE_PRINCIPAL,
            &key,
            &profile,
        );
        let authority = crate::collaboration_presence_grant::test_authority();
        let port = CollaborationPresenceProductPort::new(core)
            .unwrap()
            .with_presence_authority(authority.clone());
        set_presence(fixture, &port, &authority, PresenceDecision::Always).await;
        (port, authority)
    }

    #[cfg(unix)]
    async fn granted_presence_driver(
        fixture: &Fixture,
        core: Arc<CollaborationCore>,
        carrier: Arc<dyn Provider>,
    ) -> (
        CollaborationTransportDriver,
        CollaborationPresenceProductPort,
        Arc<crate::collaboration_presence_grant::PresenceAuthority>,
    ) {
        let (port, authority) = granted_presence_port(fixture, core.clone()).await;
        let driver = fixture
            .driver(core, carrier)
            .await
            .with_home_delivery(port.clone(), Arc::new(ProviderRegistry::new()))
            .await
            .unwrap();
        (driver, port, authority)
    }

    #[cfg(unix)]
    async fn set_presence(
        fixture: &Fixture,
        port: &CollaborationPresenceProductPort,
        authority: &crate::collaboration_presence_grant::PresenceAuthority,
        decision: PresenceDecision,
    ) {
        let profile = fixture
            .authority(fixture.device_key.clone())
            .sender_profile_for_test()
            .unwrap();
        crate::collaboration_presence_grant::set_presence_grant(
            authority,
            &fixture.data_root,
            PRESENCE_PRINCIPAL,
            &profile.document().profile_did,
            &port.presence_scope(),
            decision,
            NOW,
        )
        .await
        .unwrap();
    }

    #[cfg(unix)]
    async fn queued_presence(
        fixture: &Fixture,
        port: &CollaborationPresenceProductPort,
        request_id: &str,
    ) -> crate::collaboration_core::DurableOutgoingMessage {
        let profile = fixture
            .authority(fixture.device_key.clone())
            .sender_profile_for_test()
            .unwrap();
        let grant = crate::collaboration_presence_grant::presence_grant(
            port.presence_authority().unwrap(),
            &fixture.data_root,
            PRESENCE_PRINCIPAL,
            &profile.document().profile_did,
            &port.presence_scope(),
            crate::collaboration_presence_grant::PresencePublisher::Runtime,
            NOW,
        )
        .await
        .unwrap();
        let presence = port
            .test_core()
            .prepare_profile_outgoing(
                crate::collaboration_presence::presence_request_binding(
                    &grant.bind_request_id(request_id),
                    PRESENCE_PRINCIPAL,
                    &profile,
                )
                .unwrap(),
                &profile,
                crate::collaboration_presence::PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                NOW,
                45,
            )
            .unwrap();
        port.test_core()
            .acknowledge_outgoing_product_projection(presence.envelope_sha256())
            .unwrap();
        presence
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_profile_effect_preserves_the_replacement_profile_presence() {
        use crate::collaboration_presence_grant::{
            presence_grant, set_presence_grant, PresencePublisher,
        };
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let (driver, port, authority) =
            granted_presence_driver(&fixture, core.clone(), carrier.clone()).await;
        let old_profile = fixture
            .authority(fixture.device_key.clone())
            .sender_profile_for_test()
            .unwrap();
        let old = queued_presence(&fixture, &port, "old-profile-effect").await;

        // A selected old effect can outlive a Profile/grant replacement. The
        // new Profile has its own signed authority, grant and queued projection.
        let (key, _) = generate_keypair();
        let replacement = crate::collaboration_profile_authority::signed_profile_document_for_test(
            &key,
            "Replacement Profile",
            None,
            1,
            None,
            NOW,
            vec![core.local_device_did()],
        )
        .unwrap();
        crate::collaboration_presence_grant::store_test_profile(
            &fixture.data_root,
            PRESENCE_PRINCIPAL,
            &key,
            &replacement,
        );
        set_presence_grant(
            &authority,
            &fixture.data_root,
            PRESENCE_PRINCIPAL,
            &replacement.document().profile_did,
            &port.presence_scope(),
            PresenceDecision::Always,
            NOW,
        )
        .await
        .unwrap();
        let grant = presence_grant(
            &authority,
            &fixture.data_root,
            PRESENCE_PRINCIPAL,
            &replacement.document().profile_did,
            &port.presence_scope(),
            PresencePublisher::Runtime,
            NOW,
        )
        .await
        .unwrap();
        let fresh = port
            .prepare_presence(
                crate::collaboration_presence::presence_request_binding(
                    &grant.bind_request_id("replacement-profile-effect"),
                    PRESENCE_PRINCIPAL,
                    &replacement,
                )
                .unwrap(),
                &replacement,
                NOW,
            )
            .unwrap();
        port.project_authorized_presence(&fresh, NOW).await.unwrap();

        assert!(
            port.own_presence_effect_usable(
                fresh.envelope_sha256(),
                &replacement.document().profile_did,
                NOW,
            )
            .await
            .unwrap(),
            "replacement Profile effect must be authorized before stale cleanup"
        );
        assert!(
            core.pending_outgoing_contains(fresh.envelope_sha256(), NOW)
                .unwrap(),
            "replacement Profile effect must be pending before stale cleanup"
        );
        assert!(!port
            .own_presence_effect_usable(
                old.envelope_sha256(),
                &old_profile.document().profile_did,
                NOW,
            )
            .await
            .unwrap());
        assert!(core
            .pending_outgoing_contains(fresh.envelope_sha256(), NOW)
            .unwrap());
        let snapshot = port.authorized_snapshot(NOW).await.unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(
            snapshot.records()[0].sender_profile_did(),
            replacement.document().profile_did
        );
        let crate::collaboration_presence::OwnHistoryPresence::Usable(history) =
            port.own_history_presence(NOW).await.unwrap()
        else {
            panic!("replacement Profile must retain history authority")
        };
        assert_eq!(
            history.into_envelope().as_bytes(),
            fresh.test_envelope_bytes()
        );
        assert_eq!(driver.retry_gossip_once(NOW).await.unwrap().attempted, 1);
        let sent = carrier
            .requests()
            .into_iter()
            .filter(|request| request["op"] == "gossip_send")
            .collect::<Vec<_>>();
        assert_eq!(sent.len(), 1);
        let frame = crate::collaboration_protocol::verify_collaboration_transport_frame(
            sent[0]["message"].as_str().unwrap().as_bytes(),
        )
        .unwrap();
        assert_eq!(frame.envelope_bytes(), fresh.test_envelope_bytes());

        // A real Hidden decision still retires all current work, even when the
        // maintenance caller carries the previous Profile identity.
        set_presence_grant(
            &authority,
            &fixture.data_root,
            PRESENCE_PRINCIPAL,
            &replacement.document().profile_did,
            &port.presence_scope(),
            PresenceDecision::Hidden,
            NOW,
        )
        .await
        .unwrap();
        assert!(
            !port
                .retire_denied_current_presence(
                    PRESENCE_PRINCIPAL,
                    &old_profile.document().profile_did,
                    NOW,
                )
                .await
        );
        assert!(core.pending_outgoing(NOW).unwrap().is_empty());
        assert!(port
            .authorized_snapshot(NOW)
            .await
            .unwrap()
            .records()
            .is_empty());
        assert!(!matches!(
            port.own_history_presence(NOW).await.unwrap(),
            crate::collaboration_presence::OwnHistoryPresence::Usable(_)
        ));
        assert_eq!(driver.retry_gossip_once(NOW).await.unwrap().attempted, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn selected_presence_keeps_its_original_grant_and_pending_operation() {
        use crate::collaboration_presence_grant::{
            presence_grant, set_presence_grant, PresencePublisher,
        };
        // A currently valid grant cannot authorize an older effect. Exercise
        // both publisher replacement and a fresh generation of the same mode.
        for same_mode in [false, true] {
            let fixture = Fixture::new();
            let core = fixture.core();
            let carrier = FakeCarrier::new();
            let (driver, port, authority) =
                granted_presence_driver(&fixture, core.clone(), carrier.clone()).await;
            let first = queued_presence(&fixture, &port, "first-person").await;
            let second = "person:local:second-presence";
            crate::auth::store_test_human_principal(&fixture.data_root, second);
            crate::auth::store_test_principal_root_protection(&fixture.data_root, second);
            let (key, _) = generate_keypair();
            let profile = crate::collaboration_profile_authority::signed_profile_document_for_test(
                &key,
                "Second person",
                None,
                1,
                None,
                NOW,
                vec![core.local_device_did()],
            )
            .unwrap();
            crate::collaboration_presence_grant::store_test_profile(
                &fixture.data_root,
                second,
                &key,
                &profile,
            );
            set_presence_grant(
                &authority,
                &fixture.data_root,
                second,
                &profile.document().profile_did,
                &port.presence_scope(),
                PresenceDecision::Always,
                NOW,
            )
            .await
            .unwrap();
            let old_grant = presence_grant(
                &authority,
                &fixture.data_root,
                second,
                &profile.document().profile_did,
                &port.presence_scope(),
                PresencePublisher::Runtime,
                NOW,
            )
            .await
            .unwrap();
            let old = port
                .prepare_presence(
                    crate::collaboration_presence::presence_request_binding(
                        &old_grant.bind_request_id("second-person"),
                        second,
                        &profile,
                    )
                    .unwrap(),
                    &profile,
                    NOW,
                )
                .unwrap();
            port.project_authorized_presence(&old, NOW).await.unwrap();
            let barrier = Arc::new(tokio::sync::Barrier::new(2));
            *carrier.send_barrier.lock().unwrap() = Some(barrier.clone());
            let change = async {
                barrier.wait().await; // The first send owns the selected batch.
                if same_mode {
                    set_presence_grant(
                        &authority,
                        &fixture.data_root,
                        second,
                        &profile.document().profile_did,
                        &port.presence_scope(),
                        PresenceDecision::Hidden,
                        NOW,
                    )
                    .await
                    .unwrap();
                }
                let decision = if same_mode {
                    PresenceDecision::Always
                } else {
                    PresenceDecision::WhileOpen
                };
                set_presence_grant(
                    &authority,
                    &fixture.data_root,
                    second,
                    &profile.document().profile_did,
                    &port.presence_scope(),
                    decision,
                    NOW,
                )
                .await
                .unwrap();
                port.retire_own_presence(second, &profile.document().profile_did)
                    .unwrap();
                let publisher = if same_mode {
                    PresencePublisher::Runtime
                } else {
                    PresencePublisher::CommunityOpen
                };
                assert!(
                    presence_grant(
                        &authority,
                        &fixture.data_root,
                        second,
                        &profile.document().profile_did,
                        &port.presence_scope(),
                        publisher,
                        NOW,
                    )
                    .await
                    .is_some(),
                    "the replacement grant itself is live"
                );
                // No Chat heartbeat runs during the switch. The while-open
                // token is valid, but there is no new operation to announce.
                barrier.wait().await;
            };
            let (result, ()) = tokio::join!(driver.retry_gossip_once(NOW), change);
            assert_eq!(result.unwrap().attempted, 1);
            let sent = carrier
                .requests()
                .into_iter()
                .filter(|r| r["op"] == "gossip_send")
                .collect::<Vec<_>>();
            assert_eq!(sent.len(), 1);
            let sent_frame = crate::collaboration_protocol::verify_collaboration_transport_frame(
                sent[0]["message"].as_str().unwrap().as_bytes(),
            )
            .unwrap();
            assert_eq!(sent_frame.envelope_bytes(), first.envelope_bytes());
            assert!(!core
                .pending_outgoing_contains(old.envelope_sha256(), NOW)
                .unwrap());
            // Even a stale preparation that lands after retirement keeps its
            // old binding and cannot be projected or dispatched.
            let stale = port
                .prepare_presence(
                    crate::collaboration_presence::presence_request_binding(
                        &old_grant.bind_request_id("late-old-preparation"),
                        second,
                        &profile,
                    )
                    .unwrap(),
                    &profile,
                    NOW,
                )
                .unwrap();
            core.acknowledge_outgoing_product_projection(stale.envelope_sha256())
                .unwrap();
            port.project_authorized_presence(&stale, NOW).await.unwrap();
            assert!(!port
                .own_presence_effect_usable(
                    stale.envelope_sha256(),
                    &profile.document().profile_did,
                    NOW
                )
                .await
                .unwrap());
            // A new timer/Chat preparation under the new grant still works,
            // including within the very same heartbeat bucket.
            let publisher = if same_mode {
                PresencePublisher::Runtime
            } else {
                PresencePublisher::CommunityOpen
            };
            let new_grant = presence_grant(
                &authority,
                &fixture.data_root,
                second,
                &profile.document().profile_did,
                &port.presence_scope(),
                publisher,
                NOW,
            )
            .await
            .unwrap();
            assert_ne!(
                old_grant.bind_request_id("second-person"),
                new_grant.bind_request_id("second-person")
            );
            let fresh = port
                .prepare_presence(
                    crate::collaboration_presence::presence_request_binding(
                        &new_grant.bind_request_id("second-person"),
                        second,
                        &profile,
                    )
                    .unwrap(),
                    &profile,
                    NOW,
                )
                .unwrap();
            port.project_authorized_presence(&fresh, NOW).await.unwrap();
            assert!(port
                .own_presence_effect_usable(
                    fresh.envelope_sha256(),
                    &profile.document().profile_did,
                    NOW
                )
                .await
                .unwrap());
            // An old prepared handle also fails after the fresh projection:
            // its denial preserves the new record and history authority.
            port.project_authorized_presence(&old, NOW).await.unwrap();
            assert!(port
                .authorized_snapshot(NOW)
                .await
                .unwrap()
                .records()
                .iter()
                .any(|record| record.sender_profile_did() == profile.document().profile_did));
            let crate::collaboration_presence::OwnHistoryPresence::Usable(history) =
                port.own_history_presence(NOW).await.unwrap()
            else {
                panic!("fresh history presence")
            };
            assert_eq!(
                history.into_envelope().as_bytes(),
                fresh.test_envelope_bytes()
            );
            let result = driver.retry_gossip_once(NOW).await.unwrap();
            assert_eq!(result.attempted, 1);
            let sent = carrier
                .requests()
                .into_iter()
                .filter(|r| r["op"] == "gossip_send")
                .collect::<Vec<_>>();
            assert_eq!(sent.len(), 2);
            let frame = crate::collaboration_protocol::verify_collaboration_transport_frame(
                sent[1]["message"].as_str().unwrap().as_bytes(),
            )
            .unwrap();
            assert_eq!(frame.envelope_bytes(), fresh.test_envelope_bytes());
        }
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_queued_presence_is_not_sent_after_hidden() {
        let a = Fixture::new();
        let ac = a.core();
        let (driver, port, authority) =
            granted_presence_driver(&a, ac.clone(), FakeCarrier::new()).await;
        queued_presence(&a, &port, "granted-presence").await;
        assert_eq!(driver.retry_outgoing_once(NOW).await.unwrap().attempted, 1);
        // Hidden lands while the announcement is still queued and live; the
        // next send, as after a reconnect, discloses nothing.
        set_presence(&a, &port, &authority, PresenceDecision::Hidden).await;
        tokio::time::advance(SHARED_CUSTODY_RETRY).await;
        assert_eq!(
            driver.retry_outgoing_once(NOW + 5).await.unwrap().attempted,
            0
        );
        assert!(ac.pending_outgoing(NOW + 5).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_queued_presence_is_not_sent_after_an_epoch_bump() {
        let a = Fixture::new();
        let ac = a.core();
        let (driver, port, authority) =
            granted_presence_driver(&a, ac.clone(), FakeCarrier::new()).await;
        queued_presence(&a, &port, "granted-presence").await;
        assert_eq!(driver.retry_outgoing_once(NOW).await.unwrap().attempted, 1);
        authority.manager().revoke_all("test epoch").unwrap();
        tokio::time::advance(SHARED_CUSTODY_RETRY).await;
        assert_eq!(
            driver.retry_outgoing_once(NOW + 5).await.unwrap().attempted,
            0
        );
        assert!(ac.pending_outgoing(NOW + 5).unwrap().is_empty());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bare_driver_cannot_send_queued_own_presence() {
        let a = Fixture::new();
        let core = a.core();
        let carrier = FakeCarrier::new();
        let driver = a.driver(core.clone(), carrier.clone()).await;
        let presence = prepare_metadata(&a, &core, "bare-driver-presence");
        core.acknowledge_outgoing_product_projection(presence.envelope_sha256())
            .unwrap();
        assert_eq!(driver.retry_outgoing_once(NOW).await.unwrap().attempted, 0);
        assert!(core.pending_outgoing(NOW).unwrap().is_empty());
        assert!(carrier
            .requests()
            .iter()
            .all(|request| request["op"] != "gossip_send"));
    }

    #[cfg(unix)]
    fn remote_receipt(
        fixture: &Fixture,
        outgoing: &crate::collaboration_core::DurableOutgoingMessage,
        key: SigningKey,
    ) -> Vec<u8> {
        let authority = fixture.authority(key);
        let authorized = authority
            .authorize_incoming(
                outgoing.envelope_bytes(),
                serde_json::from_slice::<SignedCollaborationMessage>(outgoing.envelope_bytes())
                    .unwrap()
                    .signer_did
                    .as_str(),
                NOW + 1,
            )
            .unwrap();
        authority
            .prepare_acceptance_receipt(&authorized, NOW + 1)
            .unwrap()
    }

    #[cfg(unix)]
    fn peer_fixture(owner: &Fixture) -> Fixture {
        let mut peer = Fixture::new();
        peer.profile = owner.profile.clone();
        peer.grant = owner.grant.clone();
        peer
    }

    #[cfg(unix)]
    fn presence_frame(fixture: &Fixture, key: &SigningKey, now: u64) -> Vec<u8> {
        let message = fixture
            .authority(key.clone())
            .prepare_outgoing(
                SERVICE,
                crate::collaboration_presence::PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                now,
                45,
            )
            .unwrap();
        sign_collaboration_transport_frame(key, message.envelope_bytes()).unwrap()
    }

    #[cfg(unix)]
    fn observe(
        fixture: &Fixture,
        core: &Arc<CollaborationCore>,
        presence: &CollaborationPresenceProductPort,
        peer: &Fixture,
    ) {
        let wire = presence_frame(fixture, &peer.device_key, NOW);
        assert!(matches!(
            core.ingest_transport_frame(&wire, NOW).unwrap(),
            CollaborationTransportIngestion::Incoming(_)
        ));
        for handoff in presence.pending_presences().unwrap() {
            presence.project_handoff(&handoff, NOW).unwrap();
        }
    }

    #[cfg(unix)]
    fn invocation(frame: &[u8], source: &str) -> serde_json::Value {
        serde_json::json!({"op":SHARED_OP,"frame":std::str::from_utf8(frame).unwrap(),"_runtime_invocation":{
            "schema":"elastos.provider.invocation/v1", "source":SHARED_PROVIDER,"target":SHARED_PROVIDER,"op":SHARED_OP,
            "capability":format!("provider:{SHARED_PROVIDER}->{SHARED_PROVIDER}:{SHARED_OP}"), "transport":"carrier-provider-plane", "transfer":"json", "carrier":{"source_endpoint_did":source}
        }})
    }

    #[cfg(unix)]
    fn delivery(
        core: Arc<CollaborationCore>,
        registry: Arc<ProviderRegistry>,
    ) -> SharedHomeDelivery {
        SharedHomeDelivery {
            presence: CollaborationPresenceProductPort::new(core.clone()).unwrap(),
            core,
            registry: crate::collaboration_delivery::DeliveryRegistry::new(&registry),
            attempts: Arc::new(Mutex::new(SharedRetrySchedule::default())),
        }
    }

    #[cfg(unix)]
    struct Plane {
        source: String,
        peers: BTreeMap<String, SharedHomeDelivery>,
        calls: Mutex<Vec<(String, Vec<u8>)>>,
        lose_reply: AtomicBool,
        stall: bool,
        active: Arc<AtomicUsize>,
        /// Home keeps the registry; a delivery does not.
        home: std::sync::OnceLock<Arc<ProviderRegistry>>,
    }
    #[cfg(unix)]
    struct Active(Arc<AtomicUsize>);
    #[cfg(unix)]
    impl Drop for Active {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    #[cfg(unix)]
    #[async_trait::async_trait]
    impl ProviderCarrierInvoker for Plane {
        async fn invoke_carrier_provider(
            &self,
            route: &ProviderCarrierRoute,
            _: &ProviderInvocation,
            mut request: serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            let ProviderCarrierRoute::PeerDid { peer_did, .. } = route else {
                panic!("Shared selects one Home");
            };
            self.calls.lock().unwrap().push((
                peer_did.clone(),
                request["frame"].as_str().unwrap().as_bytes().to_vec(),
            ));
            self.active.fetch_add(1, Ordering::SeqCst);
            let _active = Active(self.active.clone());
            if self.stall {
                std::future::pending::<()>().await;
            }
            let remote = self
                .peers
                .get(peer_did)
                .ok_or_else(|| ProviderError::Unavailable("NoAddress".to_string()))?;
            request["_runtime_invocation"]["carrier"] =
                serde_json::json!({"source_endpoint_did":self.source});
            let response = remote
                .receive(&request, NOW + 1)
                .map_err(|error| ProviderError::Provider(error.to_string()))?;
            if self.lose_reply.swap(false, Ordering::SeqCst) {
                return Err(ProviderError::Unavailable(
                    "reply lost after durable accept".to_string(),
                ));
            }
            Ok(response)
        }
    }

    #[cfg(unix)]
    async fn home_driver(
        fixture: &Fixture,
        core: Arc<CollaborationCore>,
        carrier: Arc<FakeCarrier>,
        peer: &Fixture,
        peer_core: Arc<CollaborationCore>,
        lose_reply: bool,
        stall: bool,
    ) -> (
        CollaborationTransportDriver,
        Arc<Plane>,
        CollaborationPresenceProductPort,
    ) {
        let presence = CollaborationPresenceProductPort::new(core.clone()).unwrap();
        observe(fixture, &core, &presence, peer);
        let peers = BTreeMap::from([(
            peer_core.local_device_did(),
            delivery(peer_core, Arc::new(ProviderRegistry::new())),
        )]);
        plane_driver(fixture, core, carrier, peers, lose_reply, stall).await
    }

    #[cfg(unix)]
    async fn plane_driver(
        fixture: &Fixture,
        core: Arc<CollaborationCore>,
        carrier: Arc<dyn Provider>,
        peers: BTreeMap<String, SharedHomeDelivery>,
        lose_reply: bool,
        stall: bool,
    ) -> (
        CollaborationTransportDriver,
        Arc<Plane>,
        CollaborationPresenceProductPort,
    ) {
        let registry = Arc::new(ProviderRegistry::new());
        let (presence, _authority) = granted_presence_port(fixture, core.clone()).await;
        let plane = Arc::new(Plane {
            source: core.local_device_did(),
            peers,
            calls: Mutex::new(Vec::new()),
            lose_reply: AtomicBool::new(lose_reply),
            stall,
            active: Arc::new(AtomicUsize::new(0)),
            home: Default::default(),
        });
        registry.set_carrier_invoker(plane.clone()).await;
        let _ = plane.home.set(registry.clone());
        let driver = fixture
            .driver(core, carrier)
            .await
            .with_home_delivery(presence.clone(), registry)
            .await
            .unwrap();
        (driver, plane, presence)
    }

    /// One gossip topic whose bootstrap forwards every frame to every other
    /// joined Home. Homes share no direct path.
    #[cfg(unix)]
    struct BootstrapRelay {
        profile: VerifiedCollaborationNetworkProfile,
        homes: Mutex<Vec<(Vec<String>, u64)>>,
    }
    #[cfg(unix)]
    struct RelayCarrier {
        relay: Arc<BootstrapRelay>,
        home: usize,
    }
    #[cfg(unix)]
    impl BootstrapRelay {
        fn new(profile: &VerifiedCollaborationNetworkProfile) -> Arc<Self> {
            Arc::new(Self {
                profile: profile.clone(),
                homes: Mutex::default(),
            })
        }
        fn join(self: &Arc<Self>) -> Arc<RelayCarrier> {
            let mut homes = self.homes.lock().unwrap();
            homes.push((Vec::new(), 0));
            Arc::new(RelayCarrier {
                relay: self.clone(),
                home: homes.len() - 1,
            })
        }
        fn inbox(&self, home: &RelayCarrier) -> Vec<String> {
            self.homes.lock().unwrap()[home.home].0.clone()
        }
    }
    /// Carrier's reply to `remember_peer` for the profile's one bootstrap.
    #[cfg(unix)]
    fn remembered(profile: &VerifiedCollaborationNetworkProfile) -> serde_json::Value {
        let node = &profile.profile().bootstrap_peers[0].node_id;
        serde_json::json!({"status":"ok","data":{"added":[node]}})
    }
    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for RelayCarrier {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            unreachable!()
        }
        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }
        fn name(&self) -> &'static str {
            "test-relay-carrier"
        }
        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            let mut homes = self.relay.homes.lock().unwrap();
            match request["op"].as_str().unwrap() {
                "remember_peer" => Ok(remembered(&self.relay.profile)),
                "gossip_join_exact" => {
                    Ok(serde_json::json!({"status":"ok","data":{"topic":request["topic"]}}))
                }
                "gossip_send" => {
                    let message = request["message"].as_str().unwrap();
                    for (index, (inbox, _)) in homes.iter_mut().enumerate() {
                        if index != self.home {
                            inbox.push(message.to_string());
                        }
                    }
                    Ok(serde_json::json!({"status":"ok","data":{"remote_peer_count":1}}))
                }
                "gossip_peek" => {
                    let (inbox, cursor) = &homes[self.home];
                    let frames = inbox[*cursor as usize..]
                        .iter()
                        .take(32)
                        .map(|message| serde_json::json!({"content":message}))
                        .collect::<Vec<_>>();
                    Ok(peek(*cursor, *cursor + frames.len() as u64, frames))
                }
                "gossip_ack" => {
                    let cursor = request["cursor"].as_u64().unwrap();
                    let next = request["next_cursor"].as_u64().unwrap();
                    homes[self.home].1 = next;
                    Ok(ack(cursor, next))
                }
                _ => Err(ProviderError::Unavailable(
                    "relay has no such op".to_string(),
                )),
            }
        }
    }

    /// A fixture whose profile names `seed` as its Community bootstrap.
    #[cfg(unix)]
    fn bootstrap_fixture(seed: &SigningKey) -> Fixture {
        bootstrap_fixture_at(seed, None)
    }

    #[cfg(unix)]
    fn bootstrap_fixture_at(seed: &SigningKey, address: Option<std::net::SocketAddr>) -> Fixture {
        let mut fixture = Fixture::new();
        let key = crate::carrier::did_to_public_key(&crate::crypto::encode_signing_key_did(seed))
            .unwrap();
        let endpoint = iroh::EndpointAddr::from(key)
            .with_addrs(address.into_iter().map(iroh::TransportAddr::Ip));
        let ticket =
            serde_json::to_vec(&serde_json::json!({"topic":null,"endpoints":[endpoint]})).unwrap();
        let bootstrap = crate::collaboration_network::CollaborationBootstrapPeer {
            node_id: key.to_string(),
            connect_ticket: data_encoding::BASE32_NOPAD
                .encode(&ticket)
                .to_ascii_lowercase(),
        };
        let grant_bytes =
            canonical_default_conversation_grant_bytes(fixture.grant.grant()).unwrap();
        let (signer, _) = generate_keypair();
        fixture.profile = verified_profile(&signer, raw_sha256_cid(&grant_bytes), vec![bootstrap]);
        fixture.grant = verify_default_conversation_grant(&fixture.profile, &grant_bytes).unwrap();
        fixture
    }

    #[cfg(unix)]
    fn receipt_message_hash(frame: &str) -> String {
        let receipt =
            crate::collaboration_protocol::verify_collaboration_transport_frame(frame.as_bytes())
                .unwrap();
        let receipt: serde_json::Value = serde_json::from_slice(receipt.envelope_bytes()).unwrap();
        receipt["payload"]["message_envelope_sha256"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn direct_home_delivery_preserves_original_after_lost_reply_and_settles_only_selected_peer(
    ) {
        let a = Fixture::new();
        let b = peer_fixture(&a);
        let ac = a.core();
        let bc = b.core();
        let carrier = FakeCarrier::new();
        let outgoing = prepare_outgoing(
            &ac,
            "held-response",
            serde_json::json!({"body":"one original"}),
        );
        ac.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
            .unwrap();
        let (driver, plane, _) =
            home_driver(&a, ac.clone(), carrier.clone(), &b, bc.clone(), true, false).await;
        // The gossip broadcast fails offline next to the lost direct reply.
        assert_eq!(
            driver.retry_outgoing_once(NOW).await.unwrap().send_failures,
            2
        );
        assert_eq!(bc.summary().unwrap().pending_product_handoffs, 1);
        assert!(!ac.pending_outgoing(NOW).unwrap()[0].accepted_by(&bc.local_device_did()));
        tokio::time::advance(Duration::from_millis(500)).await;
        assert_eq!(
            driver
                .retry_outgoing_once(NOW + 1)
                .await
                .unwrap()
                .remote_broadcasts,
            1
        );
        assert_eq!(
            bc.summary().unwrap().pending_product_handoffs,
            1,
            "lost reply replays one durable acceptance"
        );
        assert!(ac.pending_outgoing(NOW + 1).unwrap()[0].accepted_by(&bc.local_device_did()));
        assert_eq!(
            driver.retry_outgoing_once(NOW + 1).await.unwrap().attempted,
            0
        );
        let calls = plane.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], calls[1]);
        let frame =
            crate::collaboration_protocol::verify_collaboration_transport_frame(&calls[0].1)
                .unwrap();
        assert_eq!(frame.envelope_bytes(), outgoing.envelope_bytes());
        let gossip = carrier
            .requests()
            .into_iter()
            .filter(|request| request["op"] == "gossip_send")
            .map(|request| request["message"].as_str().unwrap().as_bytes().to_vec())
            .collect::<Vec<_>>();
        assert_eq!(
            gossip,
            [calls[0].1.clone()],
            "one broadcast of the same original"
        );
        assert!(ac.pending_outgoing(NOW + TTL).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn blocked_metadata_cannot_delay_first_direct_attempt_or_lost_reply_retry() {
        let a = Fixture::new();
        let b = peer_fixture(&a);
        let ac = a.core();
        let bc = b.core();
        let carrier = FakeCarrier::new();
        carrier.blocked_metadata.store(true, Ordering::SeqCst);
        // The blocked send has to be a granted presence. A presence with no
        // grant is refused and never occupies gossip, so the direct chat is
        // what blocks and the next cycle has nothing left to send.
        let (driver, plane, port) =
            home_driver(&a, ac.clone(), carrier.clone(), &b, bc.clone(), true, false).await;
        // Queue both metadata originals ahead of Chat. At the 500 ms retry,
        // the first is not due for its 5 s resend; the untouched second one is.
        let metadata = [
            queued_presence(&a, &port, "local-metadata-first").await,
            queued_presence(&a, &port, "local-metadata-retry").await,
        ];
        assert_ne!(metadata[0].envelope_sha256(), metadata[1].envelope_sha256());
        for message in &metadata {
            let (_, profile_did) = message.presence_sender().unwrap();
            assert!(
                port.own_presence_effect_usable(message.envelope_sha256(), profile_did, NOW)
                    .await
                    .unwrap(),
                "blocked metadata must be authorized by the driver's presence port"
            );
            assert!(ac
                .pending_outgoing(NOW)
                .unwrap()
                .iter()
                .any(|pending| pending.envelope_sha256() == message.envelope_sha256()));
        }
        let outgoing = prepare_outgoing(&ac, "Chat", serde_json::json!({"body":"direct"}));
        ac.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
            .unwrap();
        let driver = Arc::new(driver);
        for count in [1, 2] {
            let running = driver.clone();
            let cycle = tokio::spawn(async move { running.retry_outgoing_once(NOW + 1).await });
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while plane.calls.lock().unwrap().len() < count
                || carrier
                    .requests()
                    .iter()
                    .filter(|request| request["op"] == "gossip_send")
                    .count()
                    < count
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "direct attempt waited for blocked metadata"
                );
                tokio::task::yield_now().await;
            }
            let sends = carrier
                .requests()
                .into_iter()
                .filter(|request| request["op"] == "gossip_send")
                .collect::<Vec<_>>();
            assert_eq!(
                sends.len(),
                count,
                "each direct attempt starts while its metadata send is blocked"
            );
            let frame = crate::collaboration_protocol::verify_collaboration_transport_frame(
                sends[count - 1]["message"].as_str().unwrap().as_bytes(),
            )
            .unwrap();
            assert_eq!(frame.envelope_bytes(), metadata[count - 1].envelope_bytes());
            assert!(
                !cycle.is_finished(),
                "metadata must still be pending at direct dispatch"
            );
            tokio::time::advance(SHARED_CUSTODY_FAST_RETRY).await;
            cycle.await.unwrap().unwrap();
        }
        let calls = plane.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0], calls[1],
            "the lost reply retries the same original"
        );
        assert_eq!(bc.summary().unwrap().pending_product_handoffs, 1);
        assert!(ac
            .pending_outgoing(NOW + 1)
            .unwrap()
            .iter()
            .any(
                |message| message.envelope_sha256() == outgoing.envelope_sha256()
                    && message.accepted_by(&bc.local_device_did())
            ));
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn unreachable_homes_keep_exact_expiry_and_four_attempts_rotate_without_starvation() {
        let a = Fixture::new();
        let b = peer_fixture(&a);
        let ac = a.core();
        let bc = b.core();
        let carrier = FakeCarrier::new();
        let (driver, plane, _) = home_driver(&a, ac.clone(), carrier, &b, bc, false, false).await;
        // Every selected Home is unavailable; a failure cannot discard a claim.
        plane
            .peers
            .values()
            .next()
            .unwrap()
            .core
            .set_community_joined(false)
            .unwrap();
        let mut hashes = HashSet::new();
        for i in 0..9 {
            let out = prepare_outgoing(
                &ac,
                &format!("fair-{i}"),
                serde_json::json!({"body":format!("m{i}")}),
            );
            ac.acknowledge_outgoing_product_projection(out.envelope_sha256())
                .unwrap();
            hashes.insert(out.envelope_sha256().to_string());
        }
        // Gossip keeps the same per-cycle bound and cadence beside direct.
        for expected in [4, 4, 1] {
            let result = driver.retry_outgoing_once(NOW + 3).await.unwrap();
            assert_eq!(result.attempted, 2 * expected);
            assert_eq!(result.send_failures, 2 * expected);
        }
        let attempted: HashSet<_> = plane
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|(_, frame)| {
                collaboration_message_envelope_sha256(
                    crate::collaboration_protocol::verify_collaboration_transport_frame(frame)
                        .unwrap()
                        .envelope_bytes(),
                )
            })
            .collect();
        assert_eq!(attempted, hashes);
        assert_eq!(
            driver
                .retry_outgoing_once(NOW + 100)
                .await
                .unwrap()
                .attempted,
            0,
            "wall time does not bypass monotonic cadence"
        );
        tokio::time::advance(Duration::from_secs(5)).await;
        assert_eq!(
            driver.retry_outgoing_once(NOW + 8).await.unwrap().attempted,
            8
        );
        assert_eq!(
            driver
                .retry_outgoing_once(NOW + TTL)
                .await
                .unwrap()
                .attempted,
            0
        );
        assert!(ac.pending_outgoing(NOW + TTL).unwrap().is_empty());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn shared_gossip_is_admitted_once_and_forged_provider_source_is_refused() {
        let a = Fixture::new();
        let ac = a.core();
        let (sender, _) = generate_keypair();
        let (_, message) = remote_message(&a, sender.clone(), "Shared post");
        let frame = sign_collaboration_transport_frame(&sender, &message).unwrap();
        let service = delivery(ac.clone(), Arc::new(ProviderRegistry::new()));
        let (foreign, _) = generate_keypair();
        assert!(service
            .receive(
                &invocation(&frame, &crate::crypto::encode_signing_key_did(&foreign)),
                NOW
            )
            .is_err());
        let mut raw = invocation(&frame, &crate::crypto::encode_signing_key_did(&sender));
        raw.as_object_mut().unwrap().remove("_runtime_invocation");
        assert!(service.receive(&raw, NOW).is_err());
        assert_eq!(ac.summary().unwrap().pending_product_handoffs, 0);

        let carrier = FakeCarrier::new();
        let driver = a.driver(ac.clone(), carrier.clone()).await;
        carrier.push([
            peek(0, 1, vec![gossip(&frame)]),
            serde_json::json!({"status":"ok","data":{"remote_peer_count":1}}),
            ack(0, 1),
        ]);
        assert_eq!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                incoming_acceptances: 1,
                acceptance_receipt_broadcasts: 1,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        let receipt = carrier
            .requests()
            .into_iter()
            .find(|request| request["op"] == "gossip_send")
            .unwrap()["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(ac
            .allows_gossip_receipt(receipt.as_bytes(), &frame)
            .unwrap());
        // The direct copy replays the gossip admission: one row, one receipt.
        let response = service
            .receive(
                &invocation(&frame, &crate::crypto::encode_signing_key_did(&sender)),
                NOW,
            )
            .unwrap();
        assert_eq!(
            crate::collaboration_protocol::verify_collaboration_transport_frame(receipt.as_bytes())
                .unwrap()
                .envelope_bytes(),
            response["receipt"].as_str().unwrap().as_bytes()
        );
        assert_eq!(ac.summary().unwrap().pending_product_handoffs, 1);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn seed_sender_receiver_presence_and_receipt_are_excluded_from_chat_plane() {
        let (seed, _) = generate_keypair();
        let fixture = bootstrap_fixture(&seed);
        let core = fixture.core();
        let mut seed_fixture = peer_fixture(&fixture);
        seed_fixture.device_key = seed.clone();
        let seed_core = seed_fixture.core();
        assert!(core.is_bootstrap_endpoint(&seed_core.local_device_did()));
        let outgoing = prepare_outgoing(
            &core,
            "seed-refusal",
            serde_json::json!({"body":"Home only"}),
        );
        core.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
            .unwrap();
        let normal_frame = core
            .prepare_transport_frame(outgoing.envelope_bytes())
            .unwrap();
        assert!(seed_core
            .accept_home_chat(&normal_frame, &core.local_device_did(), NOW)
            .is_err());
        let (_, seed_message) = remote_message(&fixture, seed.clone(), "seed source");
        let seed_frame = sign_collaboration_transport_frame(&seed, &seed_message).unwrap();
        assert!(core
            .accept_home_chat(&seed_frame, &seed_core.local_device_did(), NOW)
            .is_err());
        // A seed-local Core refuses Shared posts over gossip too, and no Home
        // admits a Shared post that a seed signed.
        let refused = CollaborationTransportIngestion::Rejected(
            crate::collaboration_core::CollaborationTransportRejection::BootstrapEndpoint,
        );
        assert_eq!(
            seed_core
                .ingest_transport_frame(&normal_frame, NOW)
                .unwrap(),
            refused
        );
        assert_eq!(
            core.ingest_transport_frame(&seed_frame, NOW).unwrap(),
            refused
        );
        let seed_receipt = remote_receipt(&fixture, &outgoing, seed);
        assert!(core
            .record_home_chat_acceptance(
                &seed_receipt,
                outgoing.envelope_sha256(),
                &seed_core.local_device_did(),
                NOW + 1
            )
            .is_err());
        let (other, _) = generate_keypair();
        let receipt = remote_receipt(&fixture, &outgoing, other.clone());
        assert!(core
            .record_home_chat_acceptance(
                &receipt,
                outgoing.envelope_sha256(),
                &seed_core.local_device_did(),
                NOW + 1
            )
            .is_err());
        assert!(core
            .record_home_chat_acceptance(
                &receipt,
                "sha256:wrong-original",
                &crate::crypto::encode_signing_key_did(&other),
                NOW + 1
            )
            .is_err());
        let presence = CollaborationPresenceProductPort::new(core.clone()).unwrap();
        observe(&fixture, &core, &presence, &seed_fixture);
        assert!(presence.history_participants(NOW).unwrap().is_empty());
        let seed_presence = CollaborationPresenceProductPort::new(seed_core.clone()).unwrap();
        let normal_presence = crate::collaboration_protocol::verify_collaboration_transport_frame(
            &presence_frame(&fixture, &fixture.device_key, NOW),
        )
        .unwrap();
        assert!(seed_presence
            .authorize_history_requester(
                normal_presence.envelope_bytes(),
                &core.local_device_did(),
                NOW
            )
            .is_err());
        assert_eq!(seed_core.summary().unwrap().pending_product_handoffs, 0);
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn homes_without_discovery_or_direct_path_exchange_a_post_over_bootstrap_gossip() {
        for stale_listing in [false, true] {
            let (seed, _) = generate_keypair();
            let a = bootstrap_fixture(&seed);
            let b = peer_fixture(&a);
            let mut s = peer_fixture(&a);
            s.device_key = seed;
            let (ac, bc, sc) = (a.core(), b.core(), s.core());
            if stale_listing {
                // A listing makes A dial B directly; the dial fails.
                let presence = CollaborationPresenceProductPort::new(ac.clone()).unwrap();
                observe(&a, &ac, &presence, &b);
            }
            let relay = BootstrapRelay::new(&a.profile);
            let a_carrier = relay.join();
            let b_carrier = relay.join();
            let (ad, plane, _) = plane_driver(
                &a,
                ac.clone(),
                a_carrier.clone(),
                BTreeMap::new(),
                false,
                false,
            )
            .await;
            let bd = b.driver(bc.clone(), b_carrier.clone()).await;
            let seed_carrier = relay.join();
            let sd = s.driver(sc.clone(), seed_carrier.clone()).await;
            let outgoing = prepare_outgoing(&ac, "gossip-post", serde_json::json!({"body":"hi"}));
            ac.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
                .unwrap();

            ad.retry_outgoing_once(NOW).await.unwrap();
            ad.retry_outgoing_once(NOW).await.unwrap();
            assert_eq!(relay.inbox(&b_carrier).len(), 1, "one broadcast at send");
            assert_eq!(
                plane.calls.lock().unwrap().len(),
                usize::from(stale_listing)
            );
            tokio::time::advance(SHARED_CUSTODY_RETRY).await;
            ad.retry_outgoing_once(NOW + 5).await.unwrap();
            assert_eq!(relay.inbox(&b_carrier).len(), 2, "slow re-broadcast");

            assert_eq!(
                bd.process_incoming_once(NOW + 5).await.unwrap(),
                CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                    incoming_acceptances: 2,
                    acceptance_receipt_broadcasts: 2,
                    ..CollaborationIncomingOnceSummary::default()
                })
            );
            assert_eq!(bc.pending_product_handoffs().unwrap().len(), 1);
            assert!(!ac.pending_outgoing(NOW + 5).unwrap()[0].remote_acceptance_recorded());
            assert_eq!(
                ad.process_incoming_once(NOW + 6).await.unwrap(),
                CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                    remote_acceptances: 2,
                    ..CollaborationIncomingOnceSummary::default()
                })
            );
            let accepted = &ac.pending_outgoing(NOW + 6).unwrap()[0];
            assert!(accepted.accepted_by(&bc.local_device_did()));
            assert_eq!(ac.summary().unwrap().remotely_accepted_outgoing, 1);
            tokio::time::advance(SHARED_CUSTODY_RETRY).await;
            ad.retry_outgoing_once(NOW + 11).await.unwrap();
            assert_eq!(
                relay.inbox(&b_carrier).len(),
                2,
                "the Home receipt ends gossip"
            );

            // The seed forwarded both posts and receipts and admitted none.
            assert_eq!(relay.inbox(&seed_carrier).len(), 4);
            assert!(matches!(
                sd.process_incoming_once(NOW + 11).await.unwrap(),
                CollaborationIncomingOnceOutcome::Acknowledged(summary)
                    if summary.deterministic_rejections == 4 && summary.incoming_acceptances == 0
            ));
            let seed_state = sc.summary().unwrap();
            assert_eq!(
                seed_state.pending_product_handoffs + seed_state.replay_tombstones,
                0
            );
            assert!(sc.pending_product_handoffs().unwrap().is_empty());
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn bootstrap_signed_receipt_never_accepts_a_shared_post() {
        let (seed, _) = generate_keypair();
        let a = bootstrap_fixture(&seed);
        let ac = a.core();
        let outgoing = prepare_outgoing(&ac, "seed-receipt", serde_json::json!({"body":"hi"}));
        ac.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
            .unwrap();
        let receipt = remote_receipt(&a, &outgoing, seed.clone());
        let frame = sign_collaboration_transport_frame(&seed, &receipt).unwrap();
        let carrier = FakeCarrier::new();
        carrier.push([remembered(&a.profile)]);
        let driver = a.driver(ac.clone(), carrier.clone()).await;
        carrier.push([peek(0, 1, vec![gossip(&frame)]), ack(0, 1)]);
        assert_eq!(
            driver.process_incoming_once(NOW + 1).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                deterministic_rejections: 1,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        assert_eq!(
            ac.ingest_transport_frame(&frame, NOW + 1).unwrap(),
            CollaborationTransportIngestion::Rejected(
                crate::collaboration_core::CollaborationTransportRejection::BootstrapEndpoint,
            )
        );
        assert!(ac.record_remote_acceptance(&receipt, NOW + 1).is_err());
        assert!(!ac.pending_outgoing(NOW + 1).unwrap()[0].remote_acceptance_recorded());
        assert_eq!(ac.summary().unwrap().remotely_accepted_outgoing, 0);
    }

    #[test]
    fn shared_gossip_backs_off_to_a_minute_and_presence_keeps_five_seconds() {
        let shared = (1..=7)
            .map(|sends| gossip_resend_interval(true, sends).as_secs())
            .collect::<Vec<_>>();
        assert_eq!(shared, [5, 10, 20, 40, 60, 60, 60]);
        assert!((1..=7).all(|sends| gossip_resend_interval(false, sends) == SHARED_CUSTODY_RETRY));
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn unanswered_gossip_resends_on_its_schedule_not_every_cycle() {
        let a = Fixture::new();
        let ac = a.core();
        let carrier = FakeCarrier::new();
        let (driver, port, _authority) =
            granted_presence_driver(&a, ac.clone(), carrier.clone()).await;
        let presence = queued_presence(&a, &port, "unanswered-presence").await;
        let post = prepare_outgoing(&ac, "unanswered-post", serde_json::json!({"body":"hi"}));
        for message in [&presence, &post] {
            ac.acknowledge_outgoing_product_projection(message.envelope_sha256())
                .unwrap();
        }
        // No Home answers and every broadcast fails, as with an overloaded seed.
        let mut ticks = HashMap::<String, Vec<u32>>::new();
        let mut seen = 1;
        // 400 worker cycles of 500 ms: 200 s.
        for tick in 0..400 {
            driver.retry_outgoing_once(NOW).await.unwrap();
            let requests = carrier.requests();
            for request in &requests[seen..] {
                let frame = crate::collaboration_protocol::verify_collaboration_transport_frame(
                    request["message"].as_str().unwrap().as_bytes(),
                )
                .unwrap();
                ticks
                    .entry(collaboration_message_envelope_sha256(
                        frame.envelope_bytes(),
                    ))
                    .or_default()
                    .push(tick);
            }
            seen = requests.len();
            tokio::time::advance(SHARED_CUSTODY_FAST_RETRY).await;
        }
        let gaps = |hash: &str| {
            ticks[hash]
                .windows(2)
                .map(|pair| (pair[1] - pair[0]) / 2)
                .collect::<Vec<_>>()
        };
        assert_eq!(ticks[presence.envelope_sha256()][0], 0);
        assert_eq!(
            gaps(presence.envelope_sha256()),
            vec![5; 39],
            "Presence: every 5 s"
        );
        assert_eq!(ticks[post.envelope_sha256()][0], 0);
        assert_eq!(gaps(post.envelope_sha256()), [5, 10, 20, 40, 60, 60]);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn bootstrap_node_admits_and_sends_nothing_and_consumes_the_topic() {
        let (seed, _) = generate_keypair();
        let a = bootstrap_fixture(&seed);
        let mut s = peer_fixture(&a);
        s.device_key = seed;
        let sc = s.core();
        let (home, _) = generate_keypair();
        let (_, post) = remote_message(&a, home.clone(), "Shared post");
        let ac = a.core();
        let outgoing = prepare_outgoing(&ac, "home-post", serde_json::json!({"body":"hi"}));
        let receipt =
            sign_collaboration_transport_frame(&home, &remote_receipt(&a, &outgoing, home.clone()))
                .unwrap();
        let frames = vec![
            gossip(&presence_frame(&a, &home, NOW)),
            gossip(&sign_collaboration_transport_frame(&home, &post).unwrap()),
            gossip(&receipt),
        ];
        let own = prepare_metadata(&s, &sc, "seed-presence");
        sc.acknowledge_outgoing_product_projection(own.envelope_sha256())
            .unwrap();
        let carrier = FakeCarrier::new();
        carrier.push([remembered(&a.profile)]);
        let driver = s.driver(sc.clone(), carrier.clone()).await;
        carrier.push([peek(0, 3, frames), ack(0, 3)]);
        // The Carrier forwards the topic; the Core only advances past it.
        assert_eq!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                deterministic_rejections: 3,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        assert_eq!(driver.retry_outgoing_once(NOW).await.unwrap().attempted, 0);
        assert_eq!(
            request_ops(&carrier),
            [
                "remember_peer",
                "gossip_join_exact",
                "gossip_peek",
                "gossip_ack"
            ]
        );
        let summary = sc.summary().unwrap();
        assert_eq!(
            summary.pending_product_handoffs + summary.replay_tombstones,
            0
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn redundant_receipts_that_cannot_be_stored_never_hold_the_gossip_batch() {
        // Full receipt capacity, or any storage failure such as byte capacity.
        for at_capacity in [true, false] {
            let a = Fixture::new();
            let ac = a.core();
            let outgoing = prepare_outgoing(&ac, "many-homes", serde_json::json!({"body":"hi"}));
            ac.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
                .unwrap();
            let receipt_frame = |key: SigningKey| {
                let receipt = remote_receipt(&a, &outgoing, key.clone());
                sign_collaboration_transport_frame(&key, &receipt).unwrap()
            };
            let stored = if at_capacity {
                crate::collaboration_core::MAX_ACCEPTANCE_RECEIPTS_PER_OUTGOING
            } else {
                1
            };
            for _ in 0..stored {
                ac.ingest_transport_frame(&receipt_frame(generate_keypair().0), NOW + 1)
                    .unwrap();
            }
            if !at_capacity {
                ac.inject_write_fault(WriteFault::BeforeWrite);
            }
            let (other, _) = generate_keypair();
            let frames = vec![
                gossip(&receipt_frame(generate_keypair().0)),
                gossip(&presence_frame(&a, &other, NOW)),
            ];
            let carrier = FakeCarrier::new();
            let driver = a.driver(ac.clone(), carrier.clone()).await;
            carrier.push([
                peek(0, 2, frames),
                serde_json::json!({"status":"ok","data":{"remote_peer_count":1}}),
                ack(0, 2),
            ]);
            assert_eq!(
                driver.process_incoming_once(NOW + 1).await.unwrap(),
                CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                    deterministic_rejections: 1,
                    incoming_acceptances: 1,
                    acceptance_receipt_broadcasts: 1,
                    ..CollaborationIncomingOnceSummary::default()
                })
            );
            assert!(ac.pending_outgoing(NOW + 1).unwrap()[0].remote_acceptance_recorded());
        }
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn direct_and_gossip_copies_give_one_row_and_one_receipt() {
        let a = Fixture::new();
        let b = peer_fixture(&a);
        let (ac, bc) = (a.core(), b.core());
        let relay = BootstrapRelay::new(&a.profile);
        let a_carrier = relay.join();
        let b_carrier = relay.join();
        let presence = CollaborationPresenceProductPort::new(ac.clone()).unwrap();
        observe(&a, &ac, &presence, &b);
        let peers = BTreeMap::from([(
            bc.local_device_did(),
            delivery(bc.clone(), Arc::new(ProviderRegistry::new())),
        )]);
        let (ad, plane, _) =
            plane_driver(&a, ac.clone(), a_carrier.clone(), peers, false, false).await;
        let bd = b.driver(bc.clone(), b_carrier).await;
        let outgoing = prepare_outgoing(&ac, "both-paths", serde_json::json!({"body":"hi"}));
        ac.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
            .unwrap();
        assert_eq!(
            ad.retry_outgoing_once(NOW).await.unwrap().remote_broadcasts,
            2,
            "one gossip broadcast and one direct delivery"
        );
        assert_eq!(plane.calls.lock().unwrap().len(), 1);
        assert!(ac.pending_outgoing(NOW).unwrap()[0].accepted_by(&bc.local_device_did()));
        assert_eq!(
            bd.process_incoming_once(NOW + 1).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                incoming_acceptances: 1,
                acceptance_receipt_broadcasts: 1,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        assert_eq!(bc.pending_product_handoffs().unwrap().len(), 1);
        let receipt = relay.inbox(&a_carrier).pop().unwrap();
        assert_eq!(
            ac.ingest_transport_frame(receipt.as_bytes(), NOW + 1)
                .unwrap(),
            CollaborationTransportIngestion::RemoteAcceptance(
                crate::collaboration_core::CollaborationTransportRemoteAcceptance::Replayed
            )
        );
        assert_eq!(
            ad.process_incoming_once(NOW + 1).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                remote_acceptances: 1,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        assert_eq!(ac.summary().unwrap().remotely_accepted_outgoing, 1);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn rate_limited_gossip_posts_are_held_and_released_in_order() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let (sender, _) = generate_keypair();
        let limit = crate::collaboration_rate_limit::COMMUNITY_RECEIVES_PER_SENDER_PER_WINDOW;
        let mut hashes = Vec::new();
        let mut frames = Vec::new();
        for i in 0..limit + 2 {
            let (_, message) = remote_message(&fixture, sender.clone(), &format!("post-{i}"));
            hashes.push(collaboration_message_envelope_sha256(&message));
            frames.push(gossip(
                &sign_collaboration_transport_frame(&sender, &message).unwrap(),
            ));
        }
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let count = frames.len() as u64;
        carrier.push([peek(0, count, frames)]);
        carrier.push(std::iter::repeat_n(sent.clone(), limit));
        carrier.push([ack(0, count)]);
        assert_eq!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                deterministic_rejections: 2,
                incoming_acceptances: limit,
                acceptance_receipt_broadcasts: limit,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        for handoff in core.pending_product_handoffs().unwrap() {
            core.acknowledge_product_handoff(
                handoff.authorized_message().message().envelope_sha256(),
            )
            .unwrap();
        }
        carrier.push([
            sent.clone(),
            sent,
            peek(count, count, Vec::new()),
            ack(count, count),
        ]);
        let window = crate::collaboration_rate_limit::COMMUNITY_RATE_WINDOW_SECS;
        assert_eq!(
            driver.process_incoming_once(NOW + window).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                incoming_acceptances: 2,
                acceptance_receipt_broadcasts: 2,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        let receipts = carrier
            .requests()
            .iter()
            .filter(|request| request["op"] == "gossip_send")
            .map(|request| receipt_message_hash(request["message"].as_str().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(receipts, hashes, "every post is receipted, in send order");
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn held_direct_message_retries_without_sender_and_storage_failure_retains_metadata_batch()
    {
        let fixture = Fixture::new();
        let core = fixture.core();
        let (sender, _) = generate_keypair();
        let source = crate::crypto::encode_signing_key_did(&sender);
        let receive_limit =
            crate::collaboration_rate_limit::COMMUNITY_RECEIVES_PER_SENDER_PER_WINDOW;
        let mut held_hash = None;
        for i in 0..=receive_limit {
            let (_, message) = remote_message(&fixture, sender.clone(), &format!("held-{i}"));
            if i == receive_limit {
                held_hash = Some(collaboration_message_envelope_sha256(&message));
            }
            let wire = sign_collaboration_transport_frame(&sender, &message).unwrap();
            let accepted = core.accept_home_chat(&wire, &source, NOW);
            assert_eq!(accepted.is_ok(), i < receive_limit);
        }
        for handoff in core.pending_product_handoffs().unwrap() {
            core.acknowledge_product_handoff(
                handoff.authorized_message().message().envelope_sha256(),
            )
            .unwrap();
        }
        assert!(core.pending_product_handoffs().unwrap().is_empty());
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        // No gossip peer takes the receipt; the direct sender fetches it again.
        carrier.push_failure("no gossip peer");
        carrier.push([peek(0, 0, Vec::new()), ack(0, 0)]);
        let result = driver
            .process_incoming_once(
                NOW + crate::collaboration_rate_limit::COMMUNITY_RATE_WINDOW_SECS,
            )
            .await
            .unwrap();
        assert!(
            matches!(result, CollaborationIncomingOnceOutcome::Acknowledged(summary) if summary.incoming_acceptances == 1 && summary.acceptance_receipt_broadcasts == 0)
        );
        let handoffs = core.pending_product_handoffs().unwrap();
        assert_eq!(handoffs.len(), 1);
        assert_eq!(
            handoffs[0].authorized_message().message().envelope_sha256(),
            held_hash.unwrap()
        );
        assert_eq!(
            request_ops(&carrier),
            [
                "gossip_join_exact",
                "gossip_send",
                "gossip_peek",
                "gossip_ack"
            ]
        );
        let metadata = presence_frame(&fixture, &sender, NOW + 61);
        carrier.push([serde_json::json!({"status":"ok","data":{"messages":[{"content":std::str::from_utf8(&metadata).unwrap()}],"scanned":1,"limit":32,"cursor":0,"next_cursor":1}})]);
        core.inject_write_fault(WriteFault::BeforeWrite);
        assert!(matches!(
            driver.process_incoming_once(NOW + 61).await.unwrap(),
            CollaborationIncomingOnceOutcome::RetryRequired(_)
        ));
        assert_eq!(
            carrier.requests().last().unwrap()["op"],
            "gossip_peek",
            "transient storage failure cannot acknowledge a batch"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn mixed_batch_waits_for_retryable_core_work_but_consumes_deterministic_rejections() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let (key, _) = generate_keypair();
        let original = presence_frame(&fixture, &key, NOW);
        let original_envelope =
            crate::collaboration_protocol::verify_collaboration_transport_frame(&original)
                .unwrap()
                .envelope_bytes()
                .to_vec();
        assert!(matches!(
            core.ingest_transport_frame(&original, NOW).unwrap(),
            CollaborationTransportIngestion::Incoming(_)
        ));
        core.acknowledge_product_handoff(&collaboration_message_envelope_sha256(
            &original_envelope,
        ))
        .unwrap();
        let mut conflict: SignedCollaborationMessage =
            serde_json::from_slice(&original_envelope).unwrap();
        conflict.payload.expires_at += 1;
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &key,
            COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
            &canonical_collaboration_message_bytes(&conflict.payload).unwrap(),
        );
        conflict.signature = signature;
        conflict.signer_did = signer_did;
        let conflict = sign_collaboration_transport_frame(
            &key,
            &canonical_signed_collaboration_message_bytes(&conflict).unwrap(),
        )
        .unwrap();
        let self_message = prepare_metadata(&fixture, &core, "self-metadata");
        let unknown = sign_collaboration_transport_frame(
            &key,
            br#"{"payload":{"schema":"elastos.collaboration.unknown/v1"}}"#,
        )
        .unwrap();
        let (_, shared) = remote_message(&fixture, key.clone(), "Shared post");
        let shared = sign_collaboration_transport_frame(&key, &shared).unwrap();
        let (valid_key, _) = generate_keypair();
        let metadata = presence_frame(&fixture, &valid_key, NOW);
        let frames = vec![
            serde_json::json!({"content":"not-a-frame"}),
            gossip(b"{"),
            gossip(&unknown),
            gossip(
                &core
                    .prepare_transport_frame(self_message.envelope_bytes())
                    .unwrap(),
            ),
            gossip(&conflict),
            gossip(&shared),
            gossip(&metadata),
        ];
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});
        carrier.push([
            peek(0, 7, frames.clone()),
            peek(0, 7, frames),
            sent.clone(),
            sent,
            ack(0, 7),
        ]);
        core.inject_write_fault(WriteFault::BeforeWrite);
        assert!(matches!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::RetryRequired(_)
        ));
        assert!(carrier
            .requests()
            .iter()
            .all(|request| request["op"] != "gossip_ack"));
        // The retry resumes at the frame that failed: the three rejections the
        // first cycle already consumed are not read again.
        assert_eq!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                carrier_rejected_frames: 2,
                incoming_acceptances: 2,
                acceptance_receipt_broadcasts: 2,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        assert_eq!(core.pending_product_handoffs().unwrap().len(), 2);
        let requests = carrier.requests();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request["op"] == "gossip_ack")
                .count(),
            1
        );
        assert_eq!(
            request_ops(&carrier),
            [
                "gossip_join_exact",
                "gossip_peek",
                "gossip_peek",
                "gossip_send",
                "gossip_send",
                "gossip_ack"
            ]
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request["op"] == "gossip_send")
                .count(),
            2
        );
        let receipts = requests
            .iter()
            .filter(|request| request["op"] == "gossip_send")
            .map(|request| request["message"].as_str().unwrap().as_bytes())
            .collect::<Vec<_>>();
        assert!(core.allows_gossip_receipt(receipts[0], &shared).unwrap());
        assert!(core.allows_gossip_receipt(receipts[1], &metadata).unwrap());
    }

    #[tokio::test]
    async fn empty_batch_is_acknowledged_without_product_or_transport_effects() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        carrier.push([peek(7, 7, Vec::new()), ack(7, 7)]);
        assert_eq!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(
                CollaborationIncomingOnceSummary::default()
            )
        );
        assert!(core.pending_product_handoffs().unwrap().is_empty());
        assert_eq!(
            carrier
                .requests()
                .iter()
                .filter(|request| request["op"] == "gossip_send")
                .count(),
            0
        );
        assert_eq!(
            request_ops(&carrier),
            ["gossip_join_exact", "gossip_peek", "gossip_ack"]
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn an_incoming_receipt_is_durable_before_its_single_send() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let (sender, _) = generate_keypair();
        let frame = presence_frame(&fixture, &sender, NOW);
        let envelope = crate::collaboration_protocol::verify_collaboration_transport_frame(&frame)
            .unwrap()
            .envelope_bytes()
            .to_vec();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        // A separately opened Core reads the persisted acceptance before the send.
        carrier.observe_durable_incoming_before_send(fixture.core());
        // A receipt that reaches no gossip neighbour leaves the acceptance
        // durable, so the batch completes and the Home stops reading it.
        carrier.push([
            peek(0, 1, vec![gossip(&frame)]),
            serde_json::json!({"status":"ok","broadcast":"local_only","data":{"remote_peer_count":0}}),
            ack(0, 1),
        ]);
        assert!(matches!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(_)
        ));
        assert_eq!(core.summary().unwrap().pending_product_handoffs, 1);
        core.acknowledge_product_handoff(&collaboration_message_envelope_sha256(&envelope))
            .unwrap();
        // Presence is suppressed in memory until its expiry, not tombstoned,
        // so after the ack its receipt replay is no longer a durable record.
        assert_eq!(core.summary().unwrap().replay_tombstones, 0);
        *carrier.durable_incoming_before_send.lock().unwrap() = None;

        // A send that fails outright ingests the frame just the same.
        carrier.push([peek(1, 2, vec![gossip(&frame)])]);
        carrier.push_failure("receipt send failed");
        carrier.push([ack(1, 2)]);
        assert!(matches!(
            driver.process_incoming_once(NOW + 1).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(_)
        ));
        let receipts: Vec<Vec<u8>> = carrier
            .requests()
            .iter()
            .filter(|request| request["op"] == "gossip_send")
            .map(|request| request["message"].as_str().unwrap().as_bytes().to_vec())
            .collect();
        assert_eq!(receipts.len(), 2);
        assert!(core.allows_gossip_receipt(&receipts[0], &frame).unwrap());
        assert_eq!(
            request_ops(&carrier),
            [
                "gossip_join_exact",
                "gossip_peek",
                "gossip_send",
                "gossip_ack",
                "gossip_peek",
                "gossip_send",
                "gossip_ack",
            ]
        );
    }

    #[cfg(unix)]
    /// The message each `gossip_send` receipt accepts, in send order.
    fn receipted_hashes(carrier: &FakeCarrier) -> Vec<String> {
        carrier
            .requests()
            .iter()
            .filter(|request| request["op"] == "gossip_send")
            .map(|request| receipt_message_hash(request["message"].as_str().unwrap()))
            .collect()
    }

    #[cfg(unix)]
    /// A post from its own sender, ready for the topic.
    fn remote_post(fixture: &Fixture, body: &str) -> Vec<u8> {
        let (key, message) = remote_message(fixture, generate_keypair().0, body);
        sign_collaboration_transport_frame(&key, &message).unwrap()
    }

    #[cfg(unix)]
    const PINNED_WINDOW: usize = 8;
    #[cfg(unix)]
    const PINNED_CYCLES: usize = 5;

    #[cfg(unix)]
    /// Receipts the Home gossiped in each of `PINNED_CYCLES` live cycles that
    /// all read the same Carrier range. `scripted` prepares one cycle's
    /// replies after the pinned peek.
    async fn receipts_per_pinned_cycle(
        driver: &CollaborationTransportDriver,
        carrier: &FakeCarrier,
        window: &[serde_json::Value],
        scripted: impl Fn(),
    ) -> Vec<usize> {
        let mut per_cycle = Vec::new();
        let mut seen = 0;
        for _ in 0..PINNED_CYCLES {
            carrier.push([peek(0, window.len() as u64, window.to_vec())]);
            scripted();
            // No acknowledgement reply: the Carrier keeps replaying this range.
            assert!(matches!(
                driver.process_incoming_once(NOW).await.unwrap(),
                CollaborationIncomingOnceOutcome::RetryRequired(_)
            ));
            carrier.drain_replies();
            let total = receipted_hashes(carrier).len();
            per_cycle.push(total - seen);
            seen = total;
        }
        per_cycle
    }

    #[cfg(unix)]
    /// The Carrier replays the same batch range until the Home acknowledges it
    /// (`carrier.rs:7140-7146`). A Home that cannot acknowledge must receipt
    /// those frames once, not once per 500 ms cycle.
    #[tokio::test]
    async fn a_pinned_batch_receipts_its_frames_once_when_the_acknowledgement_fails() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let window = (0..PINNED_WINDOW)
            .map(|index| gossip(&remote_post(&fixture, &format!("post-{index}"))))
            .collect::<Vec<_>>();
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});
        let per_cycle = receipts_per_pinned_cycle(&driver, &carrier, &window, || {
            carrier.push(std::iter::repeat_n(sent.clone(), PINNED_WINDOW));
        })
        .await;
        assert_eq!(per_cycle, [PINNED_WINDOW, 0, 0, 0, 0]);
    }

    #[cfg(unix)]
    /// A Home whose intake is full refuses every new frame (#409), so its
    /// batch never completes. The frames it accepted before the refusal keep
    /// their receipts; they do not earn a new one every cycle.
    #[tokio::test]
    async fn a_full_home_receipts_the_frames_it_accepted_once() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        for index in 0..crate::collaboration_core::MAX_PENDING_INCOMING - PINNED_WINDOW {
            let frame = remote_post(&fixture, &format!("fill-{index}"));
            assert!(matches!(
                core.ingest_transport_frame(&frame, NOW).unwrap(),
                CollaborationTransportIngestion::Incoming(_)
            ));
        }
        // The last frame finds the intake full and keeps the batch unfinished.
        let window = (0..=PINNED_WINDOW)
            .map(|index| gossip(&remote_post(&fixture, &format!("post-{index}"))))
            .collect::<Vec<_>>();
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});
        let per_cycle = receipts_per_pinned_cycle(&driver, &carrier, &window, || {
            carrier.push(std::iter::repeat_n(sent.clone(), PINNED_WINDOW));
        })
        .await;
        assert_eq!(per_cycle, [PINNED_WINDOW, 0, 0, 0, 0]);
    }

    #[cfg(unix)]
    /// A Home with no gossip neighbour reaches nobody with its receipts. It
    /// keeps the durable acceptance and sends each receipt once in the live
    /// cycle that ingested its frame, instead of once per cycle. The owed
    /// receipts then wait in their own queue
    /// (`receipts_that_reached_nobody_wait_in_a_bounded_queue`).
    #[tokio::test]
    async fn a_home_without_a_gossip_neighbour_receipts_its_frames_once() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let window = (0..PINNED_WINDOW)
            .map(|index| gossip(&remote_post(&fixture, &format!("post-{index}"))))
            .collect::<Vec<_>>();
        let local_only = serde_json::json!({
            "status":"ok","broadcast":"local_only","data":{"remote_peer_count":0}
        });
        let per_cycle = receipts_per_pinned_cycle(&driver, &carrier, &window, || {
            carrier.push(std::iter::repeat_n(local_only.clone(), PINNED_WINDOW));
        })
        .await;
        assert_eq!(per_cycle, [PINNED_WINDOW, 0, 0, 0, 0]);

        // Local-only delivery makes progress by itself: with the
        // acknowledgement working, this Home completes the batch and moves on.
        let receipts = receipted_hashes(&carrier).len();
        carrier.push([
            peek(0, window.len() as u64, window.clone()),
            ack(0, window.len() as u64),
        ]);
        assert!(matches!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(_)
        ));
        assert_eq!(receipted_hashes(&carrier).len(), receipts);
    }

    #[cfg(unix)]
    /// A sender re-sends its own post on its back-off until a Home receipts
    /// it. That copy arrives at a new Carrier position, so it is receipted
    /// again.
    #[tokio::test]
    async fn a_resent_post_is_receipted_again_at_its_new_carrier_position() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let (key, message) = remote_message(&fixture, generate_keypair().0, "resent post");
        let frame = sign_collaboration_transport_frame(&key, &message).unwrap();
        let hash = collaboration_message_envelope_sha256(&message);
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});
        for cursor in 0..2 {
            carrier.push([
                peek(cursor, cursor + 1, vec![gossip(&frame)]),
                sent.clone(),
                ack(cursor, cursor + 1),
            ]);
            assert!(matches!(
                driver.process_incoming_once(NOW + cursor).await.unwrap(),
                CollaborationIncomingOnceOutcome::Acknowledged(_)
            ));
        }
        assert_eq!(receipted_hashes(&carrier), [hash.clone(), hash]);
    }

    #[cfg(unix)]
    /// A post this Home never read must be ingested and receipted, even when
    /// it arrives at a Carrier position an earlier batch already used. A
    /// `gossip_leave` drops the topic buffer and its cursors
    /// (`carrier.rs:6957-6988`) and the next join starts a buffer at position
    /// 0 (`carrier.rs:1344-1350`), which
    /// `test_gossip_leave_and_join_give_the_same_cursor_a_new_frame` proves.
    #[tokio::test]
    async fn a_reused_cursor_ingests_its_frame_after_an_acknowledged_range() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let (first_key, first_message) =
            remote_message(&fixture, generate_keypair().0, "before the leave");
        let (next_key, next_message) =
            remote_message(&fixture, generate_keypair().0, "after the join");
        let first = sign_collaboration_transport_frame(&first_key, &first_message).unwrap();
        let next = sign_collaboration_transport_frame(&next_key, &next_message).unwrap();
        let first_hash = collaboration_message_envelope_sha256(&first_message);
        let next_hash = collaboration_message_envelope_sha256(&next_message);
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});

        let mut acknowledged = Vec::new();
        for (second, frame) in [(0, &first), (1, &next), (2, &first)] {
            carrier.drain_replies();
            carrier.push([peek(0, 1, vec![gossip(frame)]), sent.clone(), ack(0, 1)]);
            acknowledged.push(matches!(
                driver.process_incoming_once(NOW + second).await,
                Ok(CollaborationIncomingOnceOutcome::Acknowledged(_))
            ));
        }

        assert_eq!(
            receipted_hashes(&carrier),
            [first_hash.clone(), next_hash, first_hash],
            "each frame at the reused position earns its own receipt"
        );
        assert_eq!(
            acknowledged,
            [true, true, true],
            "every cycle completes its range"
        );
        assert_eq!(
            request_ops(&carrier),
            [
                "gossip_join_exact",
                "gossip_peek",
                "gossip_send",
                "gossip_ack",
                "gossip_peek",
                "gossip_send",
                "gossip_ack",
                "gossip_peek",
                "gossip_send",
                "gossip_ack",
            ]
        );
        assert_eq!(
            core.summary().unwrap().pending_product_handoffs,
            2,
            "both posts reached the product, and the replay added no third row"
        );
    }

    #[cfg(unix)]
    /// The same reused position, with the earlier range still unacknowledged.
    /// The held progress belongs to frames that are no longer there.
    #[tokio::test]
    async fn a_reused_cursor_ingests_its_frame_after_a_held_range() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let (first_key, first_message) =
            remote_message(&fixture, generate_keypair().0, "held before the leave");
        let (next_key, next_message) =
            remote_message(&fixture, generate_keypair().0, "after the join");
        let first = sign_collaboration_transport_frame(&first_key, &first_message).unwrap();
        let next = sign_collaboration_transport_frame(&next_key, &next_message).unwrap();
        let first_hash = collaboration_message_envelope_sha256(&first_message);
        let next_hash = collaboration_message_envelope_sha256(&next_message);
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});

        carrier.push([peek(0, 1, vec![gossip(&first)]), sent.clone()]);
        carrier.push_failure("acknowledgement failed");
        assert!(matches!(
            driver.process_incoming_once(NOW).await.unwrap(),
            CollaborationIncomingOnceOutcome::RetryRequired(_)
        ));
        carrier.push([peek(0, 1, vec![gossip(&next)]), sent, ack(0, 1)]);
        driver.process_incoming_once(NOW + 1).await.unwrap();

        assert_eq!(receipted_hashes(&carrier), [first_hash, next_hash]);
        assert_eq!(core.summary().unwrap().pending_product_handoffs, 2);
    }

    #[cfg(unix)]
    /// A receipt that reached no neighbour stays this Home's to send. A
    /// gossip-only post leaves its sender at 0, 5, 15, 35, 75, 135, 195 and
    /// 255 s of its 300 s lifetime, so a receipt dropped at 255 s leaves a
    /// post that this Home holds durably showing "Sending" until it expires.
    #[tokio::test(start_paused = true)]
    async fn a_receipt_that_reached_nobody_is_sent_again_until_the_post_expires() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let (key, message) = remote_message(&fixture, generate_keypair().0, "a post received late");
        let frame = sign_collaboration_transport_frame(&key, &message).unwrap();
        let hash = collaboration_message_envelope_sha256(&message);
        let local_only = serde_json::json!({
            "status":"ok","broadcast":"local_only","data":{"remote_peer_count":0}
        });
        // The sender's last gossip attempt; the post expires 45 s later.
        let received_at = NOW + 255;
        carrier.push([
            peek(0, 1, vec![gossip(&frame)]),
            local_only.clone(),
            ack(0, 1),
        ]);
        assert!(matches!(
            driver.process_incoming_once(received_at).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(_)
        ));
        assert_eq!(receipted_hashes(&carrier), std::slice::from_ref(&hash));

        let mut sent_at = Vec::new();
        let mut sends = 1;
        for second in 0..=60 {
            carrier.push([local_only.clone()]);
            driver
                .retry_outgoing_once(received_at + second)
                .await
                .unwrap();
            carrier.drain_replies();
            let total = receipted_hashes(&carrier).len();
            if total > sends {
                sent_at.push(second);
                sends = total;
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(
            sent_at,
            [5, 15, 35],
            "the receipt waits 5, 10 then 20 s, and the next attempt would \
             fall after the post expires"
        );
        assert!(receipted_hashes(&carrier)
            .iter()
            .all(|receipted| *receipted == hash));
    }

    #[cfg(unix)]
    /// A receipt a neighbour took is never sent again. The limit this change
    /// keeps is that a stuck batch costs one receipt per frame, not one per
    /// 500 ms cycle.
    #[tokio::test(start_paused = true)]
    async fn a_receipt_that_reached_a_neighbour_is_not_sent_again() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let frame = remote_post(&fixture, "a post receipted at once");
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});
        carrier.push([peek(0, 1, vec![gossip(&frame)]), sent.clone(), ack(0, 1)]);
        driver.process_incoming_once(NOW).await.unwrap();
        assert_eq!(receipted_hashes(&carrier).len(), 1);
        for second in 0..=60 {
            carrier.push([sent.clone()]);
            driver.retry_outgoing_once(NOW + second).await.unwrap();
            carrier.drain_replies();
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(
            receipted_hashes(&carrier).len(),
            1,
            "a receipt that went out is not retried"
        );
    }

    #[cfg(unix)]
    /// The receipts that reached nobody wait in a bounded queue: as many as
    /// the intake holds accepted posts, and four sends in one live cycle.
    #[tokio::test(start_paused = true)]
    async fn receipts_that_reached_nobody_wait_in_a_bounded_queue() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let local_only = serde_json::json!({
            "status":"ok","broadcast":"local_only","data":{"remote_peer_count":0}
        });
        let overflow = 8;
        let posts = crate::collaboration_core::MAX_PENDING_INCOMING + overflow;
        let mut hashes = Vec::new();
        for index in 0..posts {
            let (key, message) =
                remote_message(&fixture, generate_keypair().0, &format!("post-{index}"));
            let frame = sign_collaboration_transport_frame(&key, &message).unwrap();
            let hash = collaboration_message_envelope_sha256(&message);
            let cursor = index as u64;
            carrier.push([
                peek(cursor, cursor + 1, vec![gossip(&frame)]),
                local_only.clone(),
                ack(cursor, cursor + 1),
            ]);
            driver.process_incoming_once(NOW).await.unwrap();
            // The product takes each post, so the intake never refuses one.
            core.acknowledge_product_handoff(&hash).unwrap();
            hashes.push(hash);
        }
        let first_send = receipted_hashes(&carrier);
        assert_eq!(first_send.len(), posts);

        tokio::time::advance(Duration::from_secs(5)).await;
        let mut per_cycle = Vec::new();
        let mut sends = posts;
        for _ in 0..20 {
            carrier.push(std::iter::repeat_n(local_only.clone(), 8));
            driver.retry_outgoing_once(NOW + 5).await.unwrap();
            carrier.drain_replies();
            let total = receipted_hashes(&carrier).len();
            per_cycle.push(total - sends);
            sends = total;
        }
        let retried = receipted_hashes(&carrier)[posts..].to_vec();
        assert!(
            per_cycle
                .iter()
                .all(|count| *count <= MAX_CUSTODY_RETRIES_PER_CYCLE),
            "a cycle sends at most four held receipts: {per_cycle:?}"
        );
        assert_eq!(
            retried.iter().collect::<HashSet<_>>().len(),
            crate::collaboration_core::MAX_PENDING_INCOMING,
            "the queue holds as many receipts as the intake holds posts"
        );
        assert!(
            hashes[..overflow]
                .iter()
                .all(|hash| !retried.contains(hash)),
            "a full queue drops its oldest receipt for the newest one"
        );
    }

    #[cfg(unix)]
    /// The reproduction instrument for the 14 Nov Community burst: what each
    /// gossip message costs on the wire, as `gossip_send` encodes it
    /// (`carrier.rs:7008-7027`). Run it with `--nocapture`.
    #[tokio::test]
    async fn community_resend_reproduction_table() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let driver = fixture.driver(core.clone(), carrier.clone()).await;
        let post = remote_post(&fixture, "a post of ordinary length");
        let presence = presence_frame(&fixture, &generate_keypair().0, NOW);
        let sent = serde_json::json!({"status":"ok","data":{"remote_peer_count":1}});
        carrier.push([peek(0, 1, vec![gossip(&post)]), sent, ack(0, 1)]);
        driver.process_incoming_once(NOW).await.unwrap();
        let receipt = carrier
            .requests()
            .iter()
            .find(|request| request["op"] == "gossip_send")
            .map(|request| request["message"].as_str().unwrap().as_bytes().to_vec())
            .unwrap();
        let wire = |frame: &[u8]| {
            serde_json::to_vec(&crate::carrier::GossipMessage {
                sender_id: core.local_device_did(),
                sender_nick: "unknown".to_string(),
                content: String::from_utf8(frame.to_vec()).unwrap(),
                ts: NOW,
                nonce: u64::MAX,
                signature: None,
                sender_session_id: None,
                signed_author: None,
            })
            .unwrap()
            .len()
        };
        println!(
            "wire bytes: presence {} post {} receipt {}",
            wire(&presence),
            wire(&post),
            wire(&receipt)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn outgoing_observations_never_replace_verified_remote_acceptance() {
        let fixture = Fixture::new();
        let core = fixture.core();
        let carrier = FakeCarrier::new();
        let (driver, presence, _authority) =
            granted_presence_driver(&fixture, core.clone(), carrier.clone()).await;
        let mut outgoing = Vec::new();
        for request in ["metadata-one", "metadata-two", "metadata-three"] {
            outgoing.push(queued_presence(&fixture, &presence, request).await);
        }
        for message in &outgoing {
            core.acknowledge_outgoing_product_projection(message.envelope_sha256())
                .unwrap();
        }
        let (recipient, _) = generate_keypair();
        let receipt = remote_receipt(&fixture, &outgoing[0], recipient.clone());
        let receipt = sign_collaboration_transport_frame(&recipient, &receipt).unwrap();
        carrier.push([
            serde_json::json!({"status":"ok","data":{"remote_peer_count":1}}),
            serde_json::json!({"status":"ok","broadcast":"local_only","data":{"remote_peer_count":0}}),
        ]);
        carrier.push_failure("metadata send failed");
        assert_eq!(
            driver.retry_outgoing_once(NOW).await.unwrap(),
            CollaborationOutgoingRetrySummary {
                attempted: 3,
                remote_broadcasts: 1,
                local_only_buffered: 1,
                send_failures: 1,
            }
        );
        assert_eq!(core.pending_outgoing(NOW).unwrap().len(), 3);
        carrier.push([peek(0, 1, vec![gossip(&receipt)]), ack(0, 1)]);
        assert_eq!(
            driver.process_incoming_once(NOW + 1).await.unwrap(),
            CollaborationIncomingOnceOutcome::Acknowledged(CollaborationIncomingOnceSummary {
                remote_acceptances: 1,
                ..CollaborationIncomingOnceSummary::default()
            })
        );
        assert_eq!(core.pending_outgoing(NOW + 1).unwrap().len(), 2);
        assert_eq!(
            request_ops(&carrier),
            [
                "gossip_join_exact",
                "gossip_send",
                "gossip_send",
                "gossip_send",
                "gossip_peek",
                "gossip_ack",
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn leave_and_cancellation_stop_owned_direct_attempts() {
        let a = Fixture::new();
        let b = peer_fixture(&a);
        let ac = a.core();
        let bc = b.core();
        let outgoing = prepare_outgoing(&ac, "cancel", serde_json::json!({"body":"pending"}));
        ac.acknowledge_outgoing_product_projection(outgoing.envelope_sha256())
            .unwrap();
        let (driver, plane, _) = home_driver(
            &a,
            ac.clone(),
            FakeCarrier::new(),
            &b,
            bc.clone(),
            false,
            true,
        )
        .await;
        let driver = Arc::new(driver);
        let running = driver.clone();
        let task = tokio::spawn(async move { running.retry_outgoing_once(NOW).await });
        tokio::time::timeout(Duration::from_secs(1), async {
            while plane.active.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), async {
            while plane.active.load(Ordering::SeqCst) != 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        ac.set_community_joined(false).unwrap();
        assert_eq!(driver.retry_outgoing_once(NOW).await.unwrap().attempted, 0);
        bc.set_community_joined(false).unwrap();
        let frame = ac
            .prepare_transport_frame(outgoing.envelope_bytes())
            .unwrap();
        assert!(bc
            .accept_home_chat(&frame, &ac.local_device_did(), NOW)
            .is_err());
        assert!(ac
            .pending_outgoing(NOW)
            .unwrap()
            .iter()
            .any(|message| message.envelope_bytes() == outgoing.envelope_bytes()));
    }

    /// One order of events, in milliseconds after the first post.
    struct Order {
        written: Vec<u64>,
        /// When the worker of the writer's Home runs; `true` is a new start.
        rounds: Vec<(u64, bool)>,
        /// While the writer's Home is off, a confirmation finds nobody.
        off: Vec<(u64, u64)>,
        /// The writer's Home has no neighbour.
        alone: Vec<(u64, u64)>,
        homes: Vec<OtherHome>,
    }

    struct OtherHome {
        there: Vec<(u64, u64)>,
        /// Its confirmations are lost behind its neighbour.
        lost: Vec<(u64, u64)>,
        delay: u64,
        /// It starts again each time it comes back, and has forgotten which
        /// posts it held and counted.
        forgets: bool,
    }

    /// What another Home does with the posts of this one writer, with the limit
    /// and the holding that a real Home has.
    struct Intake {
        limit: ProfileRateLimiter,
        held: HeldFrames,
        /// What came since its last round.
        came: Vec<usize>,
        accepted: HashSet<usize>,
        /// Confirmations that wait for a neighbour.
        owed: Vec<usize>,
        waiting: HashSet<usize>,
        /// Posts it held when it started again: nothing held is on disk.
        forgotten: HashSet<usize>,
        /// Posts that came while it held five of this writer.
        dropped: HashSet<usize>,
        next_round: u64,
    }

    impl Intake {
        fn new(next_round: u64) -> Self {
            Self {
                limit: ProfileRateLimiter::new(
                    COMMUNITY_RECEIVES_PER_SENDER_PER_WINDOW,
                    COMMUNITY_RATE_WINDOW_SECS,
                ),
                held: HeldFrames::default(),
                came: Vec::new(),
                accepted: HashSet::new(),
                owed: Vec::new(),
                waiting: HashSet::new(),
                forgotten: HashSet::new(),
                dropped: HashSet::new(),
                next_round,
            }
        }

        fn start_again(&mut self) {
            let mut fresh = Self::new(self.next_round);
            fresh.accepted = std::mem::take(&mut self.accepted);
            fresh.dropped = std::mem::take(&mut self.dropped);
            fresh.forgotten = std::mem::take(&mut self.forgotten);
            fresh.forgotten.extend(self.waiting.drain());
            *self = fresh;
        }

        /// As `process_incoming_once`: first what it holds, then what came.
        fn round(&mut self, written: &[u64], now: u64) {
            for held in self.held.take(now) {
                let post = std::str::from_utf8(held.frame()).unwrap().parse().unwrap();
                self.ingest(post, written, now);
                self.held.complete(held);
            }
            for post in std::mem::take(&mut self.came) {
                self.ingest(post, written, now);
            }
        }

        fn ingest(&mut self, post: usize, written: &[u64], now: u64) {
            let expires_at = NOW + written[post] / 1_000 + TTL;
            if expires_at <= now {
                return;
            }
            if !self.accepted.contains(&post) {
                if self.limit.check("writer", now).is_err() {
                    let name = post.to_string();
                    let held = HeldFrame::new(name.as_bytes(), &name, "writer", expires_at);
                    match self.held.hold(held, now) {
                        HoldOutcome::Held => self.waiting.insert(post),
                        HoldOutcome::Dropped => self.dropped.insert(post),
                        HoldOutcome::HomeFull => unreachable!("one writer cannot fill a Home"),
                    };
                    return;
                }
                self.limit.record("writer", now);
                self.accepted.insert(post);
                self.waiting.remove(&post);
            }
            self.owed.push(post);
        }
    }

    /// Numbers that are the same in every run of a test.
    struct Chance(u64);

    impl Chance {
        fn below(&mut self, end: u64) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut x = self.0;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (x ^ (x >> 31)) % end
        }

        /// Up to `most` spans; every second one begins in the last 40 s of the
        /// first post, where one lost send is the last one.
        fn spans(&mut self, most: u64, longest: u64) -> Vec<(u64, u64)> {
            let mut spans = Vec::new();
            for _ in 0..self.below(most + 1) {
                let from = match self.below(2) {
                    0 => self.below(300_000),
                    _ => 260_000 + self.below(40_000),
                };
                spans.push((from, from + 500 + self.below(longest)));
            }
            spans
        }

        fn order(&mut self) -> Order {
            let apart = [1, 10_000, 100_000][self.below(3) as usize];
            let mut written = vec![0];
            for _ in 0..self.below(7) {
                written.push(self.below(apart));
            }
            written.sort_unstable();
            let (off, pauses) = (self.spans(3, 40_000), self.spans(2, 12_000));
            let mut rounds = vec![(0, true)];
            let (mut at, mut start) = (0, false);
            while at < written[written.len() - 1] + 300_000 {
                at += 500 + self.below(40);
                let is_off = within_any(&off, at);
                start |= is_off;
                if !is_off && !within_any(&pauses, at) {
                    rounds.push((at, std::mem::take(&mut start)));
                }
            }
            let homes = (0..=self.below(4))
                .map(|_| {
                    let mut there = self.spans(3, 90_000);
                    if self.below(3) == 0 {
                        there.push((0, self.below(400_000)));
                    }
                    OtherHome {
                        there,
                        lost: self.spans(2, 60_000),
                        delay: self.below(1_500),
                        forgets: false,
                    }
                })
                .collect();
            Order {
                written,
                rounds,
                off,
                alone: self.spans(2, 20_000),
                homes,
            }
        }
    }

    impl Chance {
        /// An order in which the writer also writes in bursts, as fast as a
        /// Home lets a Profile write, and some of the others start again.
        fn order_with_bursts(&mut self) -> Order {
            let mut order = self.order();
            for _ in 0..=self.below(4) {
                let from = match self.below(2) {
                    0 => self.below(300_000),
                    _ => 250_000 + self.below(60_000),
                };
                for _ in 0..=self.below(5) {
                    order.written.push(from + self.below(10_000));
                }
            }
            order.written.sort_unstable();
            let limit =
                ProfileRateLimiter::new(COMMUNITY_SENDS_PER_WINDOW, COMMUNITY_RATE_WINDOW_SECS);
            order.written.retain(|at| {
                let now = NOW + at / 1_000;
                let fits = limit.check("writer", now).is_ok();
                if fits {
                    limit.record("writer", now);
                }
                fits
            });
            let end = order.written[order.written.len() - 1] + 300_000;
            while order.rounds[order.rounds.len() - 1].0 < end {
                let at = order.rounds[order.rounds.len() - 1].0 + 500 + self.below(40);
                order.rounds.push((at, false));
            }
            for home in &mut order.homes {
                home.forgets = self.below(2) == 0;
            }
            order
        }
    }

    fn within_any(spans: &[(u64, u64)], at: u64) -> bool {
        spans.iter().any(|(from, to)| (*from..*to).contains(&at))
    }

    /// The choice of a round as the published state a85358b7c8 makes it.
    fn published_choice(
        sent: &mut HashMap<String, (Instant, u32)>,
        pending: Vec<DurableOutgoingMessage>,
        attempted_at: Instant,
    ) -> Vec<DurableOutgoingMessage> {
        let live = pending
            .into_iter()
            .filter(|message| !message.shared_chat() || !message.remote_acceptance_recorded())
            .collect::<Vec<_>>();
        let mut shared = 0;
        let selected = live
            .into_iter()
            .filter(|message| {
                if message.shared_chat() && shared == 4 {
                    return false;
                }
                let due = sent
                    .get(message.envelope_sha256())
                    .is_none_or(|(last, sends)| {
                        let wait = [5, 10, 20, 40, 60][(*sends as usize - 1).min(4)];
                        attempted_at.duration_since(*last) >= Duration::from_secs(wait)
                    });
                shared += usize::from(due && message.shared_chat());
                due
            })
            .collect::<Vec<_>>();
        for message in &selected {
            let entry = sent
                .entry(message.envelope_sha256().to_string())
                .or_insert((attempted_at, 0));
            *entry = (attempted_at, entry.1 + 1);
        }
        selected
    }

    /// What one rule makes of an order. The keys of the two maps are the other
    /// Home and the post, the values the first moment.
    #[derive(Default)]
    struct Outcome {
        /// The sends of posts that nobody had confirmed.
        first: Vec<(u64, usize)>,
        repeats: Vec<(u64, usize)>,
        /// With a limit, the moment the other Home accepts the post.
        arrived: std::collections::BTreeMap<(usize, usize), u64>,
        confirmed: std::collections::BTreeMap<(usize, usize), u64>,
        intakes: Vec<Intake>,
    }

    impl Outcome {
        fn confirm(&mut self, order: &Order, index: usize, post: usize, at: u64) {
            let home = &order.homes[index];
            let back = at + home.delay;
            if !within_any(&home.lost, back) && !within_any(&order.off, back) {
                let known = self.confirmed.entry((index, post)).or_insert(back);
                *known = back.min(*known);
            }
        }
    }

    /// `limited`: the other Homes accept five posts in ten seconds and hold
    /// what comes besides; without it a post that arrives is there.
    fn play(order: &Order, published: bool, limited: bool, epoch: Instant) -> Outcome {
        let mut intakes = (0..order.homes.len() as u64)
            .map(|index| Intake::new(index * 97 % 500))
            .collect::<Vec<_>>();
        let mut outcome = Outcome::default();
        let mut sent = HashMap::new();
        let mut schedule = GossipSchedule::default();
        for (at, new_start) in &order.rounds {
            for (index, home) in order.homes.iter().enumerate().filter(|_| limited) {
                let intake = &mut intakes[index];
                while intake.next_round <= *at {
                    let round = intake.next_round;
                    intake.next_round += 500;
                    let there = within_any(&home.there, round);
                    if home.forgets && !there {
                        intake.start_again();
                        continue;
                    }
                    intake.round(&order.written, NOW + round / 1_000);
                    for post in &intake.accepted {
                        outcome.arrived.entry((index, *post)).or_insert(round);
                    }
                    for post in intake.owed.drain(..).filter(|_| there) {
                        outcome.confirm(order, index, post, round);
                    }
                }
            }
            if *new_start {
                sent.clear();
                schedule = GossipSchedule::default();
            }
            let now = NOW + at / 1_000;
            let attempted_at = epoch + Duration::from_millis(*at);
            let mut pending = Vec::new();
            for (post, written) in order.written.iter().enumerate() {
                let created_at = NOW + written / 1_000;
                if written <= at && now < created_at + TTL {
                    let known = (0..order.homes.len())
                        .filter_map(|home| outcome.confirmed.get(&(home, post)))
                        .any(|known| known <= at);
                    let name = post.to_string();
                    pending.push(DurableOutgoingMessage::post_for_test(
                        &name, created_at, known,
                    ));
                }
            }
            let selected = if published {
                published_choice(&mut sent, pending, attempted_at)
            } else {
                schedule.select(pending, attempted_at, now)
            };
            assert!(selected.len() <= 4, "a round takes four posts");
            for message in selected {
                let post = message.envelope_sha256().parse::<usize>().unwrap();
                if message.remote_acceptance_recorded() {
                    outcome.repeats.push((*at, post));
                } else {
                    outcome.first.push((*at, post));
                }
                schedule.attempted(&message, attempted_at);
                if within_any(&order.alone, *at) {
                    continue;
                }
                schedule.taken(&message, now);
                for (index, home) in order.homes.iter().enumerate() {
                    if !within_any(&home.there, *at) {
                        continue;
                    }
                    if limited {
                        intakes[index].came.push(post);
                        continue;
                    }
                    outcome.arrived.entry((index, post)).or_insert(*at);
                    outcome.confirm(order, index, post, *at);
                }
            }
        }
        outcome.intakes = intakes;
        outcome
    }

    /// The repeats of confirmed posts come besides the published rule. So
    /// whatever happens, a post and a confirmation that arrive by the published
    /// rule arrive now too, and not a moment later.
    #[test]
    fn the_repeats_take_nothing_from_the_published_rule_in_any_order() {
        let epoch = Instant::now();
        let mut chance = Chance(20_261_227);
        let (mut the_same, mut more) = (0, 0);
        for number in 0..4_000 {
            let order = chance.order();
            let old = play(&order, true, false, epoch);
            let new = play(&order, false, false, epoch);
            for (what, old, new) in [
                ("post", &old.arrived, &new.arrived),
                ("confirmation", &old.confirmed, &new.confirmed),
            ] {
                for (key, before) in old {
                    let after = new.get(key);
                    assert!(
                        after.is_some_and(|after| after <= before),
                        "order {number}: {what} {key:?} came at {before} ms, now {after:?}"
                    );
                }
                the_same += old.len();
                more += new.len() - old.len();
            }
            assert!(old.repeats.is_empty());
            assert_eq!(new.first, old.first, "order {number}");
            let sends = new.first.iter().chain(&new.repeats);
            for (at, post) in &new.repeats {
                let age = at / 1_000 - order.written[*post] / 1_000;
                assert!((75..TTL).contains(&age), "order {number}: age {age}");
                // A new start does not know what went out before it.
                let mut starts = order
                    .rounds
                    .iter()
                    .filter(|(round, new)| *new && round <= at);
                let started = starts.next_back().unwrap().0;
                let sends = sends.clone().filter(|(sent, _)| *sent >= started);
                let before = sends.clone().filter(|(sent, _)| sent < at);
                assert!(
                    !before
                        .clone()
                        .any(|(sent, other)| other == post && sent + 5_000 > *at),
                    "order {number}: post {post} twice in 5 s at {at} ms"
                );
                let in_window = sends
                    .clone()
                    .filter(|(sent, _)| sent <= at && sent + 10_000 > *at)
                    .map(|(_, post)| post)
                    .collect::<HashSet<_>>();
                assert!(in_window.len() <= 4, "order {number}: {in_window:?}");
            }
        }
        assert!(the_same > 10_000 && more > 1_000, "{the_same}, {more}");
    }

    /// Post 0 has no confirmation. Post 1 is confirmed by a Home that leaves,
    /// and its repeat is due just before the writer's four new posts, for which
    /// the other Home has a place each. The writer's Home starts at `start`.
    fn five_places_and_six_posts(start: u64, repeated: u64, joins: u64, new: [u64; 4]) -> Order {
        let off = (256_000, start);
        let mut written = vec![0, repeated];
        written.extend(new);
        let rounds = (0..1_200)
            .map(|round| round * 500)
            .filter(|at| !within_any(&[off], *at))
            .map(|at| (at, at == 0 || at == start))
            .collect();
        let home = |from, to| OtherHome {
            there: vec![(from, to)],
            lost: Vec::new(),
            delay: 100,
            forgets: false,
        };
        Order {
            written,
            rounds,
            off: vec![off],
            alone: Vec::new(),
            homes: vec![home(repeated, 255_000), home(joins, 600_000)],
        }
    }

    /// The other Homes accept five posts of a writer in ten seconds and hold
    /// what comes besides. A repeat can take such a place. A post that a Home
    /// accepts by the published rule it accepts now too, at most ten seconds
    /// later. Two kinds are worse, and counted here: the receiving Home starts
    /// again and forgets what it held, or it holds five posts of the writer
    /// already and drops one more.
    #[test]
    fn a_repeat_delays_what_a_home_accepts_by_ten_seconds_at_most() {
        let epoch = Instant::now();
        let mut chance = Chance(12_131_227);
        let fixed = [
            // Post 0 goes out last at 298 s: the repeat of 293 s waits.
            five_places_and_six_posts(
                283_000,
                218_000,
                292_000,
                [294_000, 295_000, 296_000, 297_000],
            ),
            // Post 0 has 20 s to live: the repeat of 280 s goes out, and post 0
            // of 283 s is held until 290 s.
            five_places_and_six_posts(
                268_000,
                205_000,
                279_000,
                [280_500, 281_000, 281_500, 282_000],
            ),
        ];
        let delays = fixed.map(|order| {
            let old = play(&order, true, true, epoch);
            let new = play(&order, false, true, epoch);
            assert!(old.arrived.keys().all(|key| new.arrived.contains_key(key)));
            assert!(!old.arrived.contains_key(&(1, 1)) && new.arrived.contains_key(&(1, 1)));
            new.arrived[&(1, 0)] - old.arrived[&(1, 0)]
        });
        assert_eq!(delays, [0, 7_000]);

        let (mut compared, mut more, mut later, mut slowest) = (0, 0, 0, 0);
        let (mut forgotten, mut dropped) = (0, 0);
        for number in 0..2_000 {
            let order = chance.order_with_bursts();
            let old = play(&order, true, true, epoch);
            let new = play(&order, false, true, epoch);
            for (key, before) in &old.arrived {
                compared += 1;
                let after = new.arrived.get(key);
                let delay = after.map(|after| after.saturating_sub(*before));
                if let Some(delay) = delay.filter(|delay| *delay <= 10_000) {
                    later += usize::from(delay > 0);
                    slowest = slowest.max(delay);
                    continue;
                }
                let intake = &new.intakes[key.0];
                if intake.forgotten.contains(&key.1) {
                    forgotten += 1;
                } else if intake.dropped.contains(&key.1) {
                    dropped += 1;
                } else {
                    panic!("order {number}: {key:?} accepted at {before} ms, now {after:?}");
                }
            }
            let all = new.arrived.keys();
            more += all.filter(|key| !old.arrived.contains_key(key)).count();
        }
        println!("{compared} compared, {more} more, {later} later by {slowest} ms at most");
        assert!(compared > 20_000 && more > 5_000 && later > 100);
        assert_eq!((forgotten, dropped), (9, 1));
    }

    /// The first of these orders with real Homes. B confirms the second post
    /// and leaves; C comes when the first has eight seconds to live.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_repeat_waits_while_a_post_without_a_confirmation_ends() {
        let (seed, _) = generate_keypair();
        let a = bootstrap_fixture(&seed);
        let (b, c) = (peer_fixture(&a), peer_fixture(&a));
        let (ac, bc, cc) = (a.core(), b.core(), c.core());
        let relay = BootstrapRelay::new(&a.profile);
        let (writer, _) = generate_keypair();
        let mut ad = a.driver(ac.clone(), relay.join()).await;
        let (mut bd, mut cd) = (None, None);
        let (mut posts, mut shown) = (Vec::new(), Vec::new());
        for second in 0..320 {
            let now = NOW + second;
            if [0, 218, 294, 295, 296, 297].contains(&second) {
                let body = serde_json::json!({"body":format!("post {second}")});
                let post = prepare_post(&ac, &writer, &format!("post-{second}"), body, now);
                ac.acknowledge_outgoing_product_projection(post.envelope_sha256())
                    .unwrap();
                posts.push((post.envelope_sha256().to_string(), second));
            }
            match second {
                218 => bd = Some(b.driver(bc.clone(), relay.join()).await),
                255 => bd = None,
                283 => ad = a.driver(ac.clone(), relay.join()).await,
                292 => cd = Some(c.driver(cc.clone(), relay.join()).await),
                _ => {}
            }
            ad.retry_outgoing_once(now).await.unwrap();
            for driver in [&bd, &cd].into_iter().flatten() {
                driver.process_incoming_once(now).await.unwrap();
            }
            for arrived in cc.pending_product_handoffs().unwrap() {
                let hash = arrived.authorized_message().message().envelope_sha256();
                let (_, written) = posts.iter().find(|(post, _)| post == hash).unwrap();
                shown.push((*written, second));
                cc.acknowledge_product_handoff(hash).unwrap();
            }
            ad.process_incoming_once(now).await.unwrap();
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        let expected = [
            (294, 294),
            (295, 295),
            (296, 296),
            (297, 297),
            (0, 298),
            (218, 305),
        ];
        assert_eq!(shown, expected, "the post written at, shown by C at");
    }

    /// One post, by the second each other Home comes and stays: when it goes
    /// out, that each Home shows it once, and how many confirmations come.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_confirmed_post_goes_out_again_at_four_ages_for_the_homes_that_missed_it() {
        let ordinary: &[u64] = &[0, 75, 135, 195, 290];
        let late: &[u64] = &[0, 5, 15, 35, 75, 135, 195, 255, 290];
        let orders: [(&[u64], &[u64], usize); 10] = [
            (&[0, 1], ordinary, 9),
            (&[0, 40, 115], ordinary, 12),
            (&[0, 250], ordinary, 6),
            (&[0, 210, 289], ordinary, 7),
            (&[70], &[0, 5, 15, 35, 75, 135, 195, 290], 4),
            (&[250], late, 2),
            (&[210, 250], late, 4),
            (&[0; 1], ordinary, 5),
            (&[0; 4], ordinary, 20),
            (&[0; 19], ordinary, 95),
        ];
        for (comes, expected, confirmations) in orders {
            let (seed, _) = generate_keypair();
            let a = bootstrap_fixture(&seed);
            let ac = a.core();
            let relay = BootstrapRelay::new(&a.profile);
            let a_carrier = relay.join();
            let ad = a.driver(ac.clone(), a_carrier.clone()).await;
            let post = prepare_outgoing(&ac, "one-post", serde_json::json!({"body":"hi"}));
            ac.acknowledge_outgoing_product_projection(post.envelope_sha256())
                .unwrap();
            let mut others = Vec::new();
            let mut sent_at = Vec::new();
            for second in 0..TTL {
                let now = NOW + second;
                for _ in comes.iter().filter(|comes| **comes == second) {
                    let fixture = peer_fixture(&a);
                    let core = fixture.core();
                    let driver = fixture.driver(core.clone(), relay.join()).await;
                    others.push((fixture, core, driver, 0));
                }
                let sent = ad.retry_outgoing_once(now).await.unwrap();
                sent_at.extend((sent.remote_broadcasts > 0).then_some(second));
                for (_, core, driver, shown) in &mut others {
                    driver.process_incoming_once(now).await.unwrap();
                    for arrived in core.pending_product_handoffs().unwrap() {
                        *shown += 1;
                        let message = arrived.authorized_message().message();
                        core.acknowledge_product_handoff(message.envelope_sha256())
                            .unwrap();
                    }
                }
                ad.process_incoming_once(now).await.unwrap();
                tokio::time::advance(Duration::from_secs(1)).await;
            }
            assert_eq!(sent_at, expected, "{comes:?}");
            let known = &ac.pending_outgoing(NOW + TTL - 1).unwrap()[0];
            for (_, core, _, shown) in &others {
                assert_eq!(*shown, 1, "each Home shows it once: {comes:?}");
                assert!(known.accepted_by(&core.local_device_did()));
            }
            assert_eq!(relay.inbox(&a_carrier).len(), confirmations, "{comes:?}");
        }
    }

    /// The writer's Home starts again, and a hidden Home comes `joins`. A post
    /// that nobody confirmed goes out at the published times, also when the
    /// worker stands still in between; one that somebody confirmed goes out at
    /// the ages that are still to come.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_new_start_keeps_the_published_times_and_makes_up_no_age() {
        type Run = (bool, u64, std::ops::Range<u64>, u64, &'static [u64], bool);
        let runs: [Run; 11] = [
            (false, 291, 0..0, 294, &[291, 296], true),
            (false, 288, 0..0, 291, &[288, 293], true),
            (false, 288, 0..0, 294, &[288, 293], false),
            (false, 278, 283..288, 294, &[278, 288, 298], true),
            (false, 261, 0..0, 294, &[261, 266, 276, 296], true),
            (false, 257, 0..0, 260, &[257, 262, 272, 292], true),
            (
                false,
                100,
                0..0,
                294,
                &[100, 105, 115, 135, 175, 235, 295],
                true,
            ),
            (true, 100, 0..0, 194, &[135, 195, 290], true),
            (true, 200, 0..0, 203, &[290], true),
            (true, 100, 130..200, 200, &[200, 290], true),
            (true, 291, 0..0, 292, &[], false),
        ];
        for (confirmed, start, pause, joins, expected, arrives) in runs {
            let (seed, _) = generate_keypair();
            let a = bootstrap_fixture(&seed);
            let ac = a.core();
            let relay = BootstrapRelay::new(&a.profile);
            let post = prepare_outgoing(&ac, "late-start", serde_json::json!({"body":"hi"}));
            ac.acknowledge_outgoing_product_projection(post.envelope_sha256())
                .unwrap();
            let before = a.driver(ac.clone(), relay.join()).await;
            before.retry_outgoing_once(NOW).await.unwrap();
            drop(before);
            if confirmed {
                let receipt = remote_receipt(&a, &post, generate_keypair().0);
                ac.record_remote_acceptance(&receipt, NOW + 1).unwrap();
            }
            let again = a.driver(ac.clone(), relay.join()).await;
            let c = peer_fixture(&a);
            let cc = c.core();
            let mut cd = None;
            let mut sent_at = Vec::new();
            for second in start..TTL {
                if second == joins {
                    cd = Some(c.driver(cc.clone(), relay.join()).await);
                }
                if !pause.contains(&second) {
                    let sent = again.retry_outgoing_once(NOW + second).await.unwrap();
                    sent_at.extend((sent.remote_broadcasts > 0).then_some(second));
                }
                if let Some(cd) = &cd {
                    cd.process_incoming_once(NOW + second).await.unwrap();
                }
                tokio::time::advance(Duration::from_secs(1)).await;
            }
            assert_eq!(sent_at, expected, "a new start at {start}");
            let shown = cc.pending_product_handoffs().unwrap().len();
            assert_eq!(shown, usize::from(arrives), "a new start at {start}");
        }
    }

    /// Five posts of one second and one round at `age`. Those that nobody
    /// confirmed go first, as published; the repeats take what is left, and
    /// nothing in the last 20 s of a post that nobody confirmed.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn repeats_take_only_the_places_that_other_posts_leave() {
        let rounds: [(u64, &[usize], &[usize]); 7] = [
            (195, &[0, 1, 2, 3], &[4, 0, 1, 2]),
            (299, &[0, 1, 2, 3], &[4]),
            (299, &[1, 3], &[0, 2, 4]),
            (290, &[], &[0, 1, 2, 3]),
            (290, &[0], &[1, 2, 3, 4]),
            (290, &[0, 1, 2, 3], &[4]),
            (290, &[0, 1, 2, 3, 4], &[0, 1, 2, 3]),
        ];
        for (age, confirmed, expected) in rounds {
            let (seed, _) = generate_keypair();
            let a = bootstrap_fixture(&seed);
            let ac = a.core();
            let mut posts = Vec::new();
            for index in 0..5 {
                let body = serde_json::json!({"body":format!("post {index}")});
                let post = prepare_outgoing(&ac, &format!("post-{index}"), body);
                ac.acknowledge_outgoing_product_projection(post.envelope_sha256())
                    .unwrap();
                if confirmed.contains(&index) {
                    let receipt = remote_receipt(&a, &post, generate_keypair().0);
                    ac.record_remote_acceptance(&receipt, NOW + 1).unwrap();
                }
                posts.push(post.envelope_sha256().to_string());
            }
            let relay = BootstrapRelay::new(&a.profile);
            let c = relay.join();
            let again = a.driver(ac.clone(), relay.join()).await;
            again.retry_outgoing_once(NOW + age).await.unwrap();
            let arrived = relay.inbox(&c);
            let arrived = arrived.iter().map(|frame| {
                let frame = crate::collaboration_protocol::verify_collaboration_transport_frame(
                    frame.as_bytes(),
                )
                .unwrap();
                let hash = collaboration_message_envelope_sha256(frame.envelope_bytes());
                posts.iter().position(|post| *post == hash).unwrap()
            });
            assert_eq!(arrived.collect::<Vec<_>>(), expected, "{confirmed:?}");
        }
    }

    /// A repeat that no neighbour took is not used up: it goes out when the
    /// writer's Home has a neighbour again.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_repeat_that_reached_nobody_goes_out_when_somebody_is_there() {
        let (seed, _) = generate_keypair();
        let a = bootstrap_fixture(&seed);
        let ac = a.core();
        let post = prepare_outgoing(&ac, "alone", serde_json::json!({"body":"hi"}));
        ac.acknowledge_outgoing_product_projection(post.envelope_sha256())
            .unwrap();
        let receipt = remote_receipt(&a, &post, generate_keypair().0);
        ac.record_remote_acceptance(&receipt, NOW + 1).unwrap();
        let pending = |second| ac.pending_outgoing(NOW + second).unwrap();
        let mut schedule = GossipSchedule::default();
        let (epoch, mut tried) = (Instant::now(), Vec::new());
        for second in 60..TTL {
            let at = epoch + Duration::from_secs(second);
            for message in schedule.select(pending(second), at, NOW + second) {
                schedule.attempted(&message, at);
                if second >= 85 {
                    schedule.taken(&message, NOW + second);
                }
                tried.push(second);
            }
        }
        assert_eq!(tried, [75, 80, 85, 135, 195, 290]);
    }

    /// A neighbour took the confirmation of B, and it was lost behind it. B
    /// confirms every copy, so the writer learns with the next one that B has
    /// the post.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_confirmation_that_was_lost_on_the_way_comes_with_the_next_copy() {
        for (comes, lost_until, expected, known) in [
            (0, 1, &[0, 5, 75, 135, 195, 290][..], 5),
            (190, 200, &[195, 255, 290][..], 255),
        ] {
            let (seed, _) = generate_keypair();
            let a = bootstrap_fixture(&seed);
            let b = peer_fixture(&a);
            let (ac, bc) = (a.core(), b.core());
            let relay = BootstrapRelay::new(&a.profile);
            let a_carrier = relay.join();
            let ad = a.driver(ac.clone(), a_carrier.clone()).await;
            let mut bd = None;
            let post = prepare_outgoing(&ac, "lost", serde_json::json!({"body":"hi"}));
            ac.acknowledge_outgoing_product_projection(post.envelope_sha256())
                .unwrap();
            let mut confirmed_at = Vec::new();
            let mut known_at = None;
            for second in 0..TTL {
                let now = NOW + second;
                if second == comes {
                    bd = Some(b.driver(bc.clone(), relay.join()).await);
                }
                ad.retry_outgoing_once(now).await.unwrap();
                let before = relay.inbox(&a_carrier).len();
                if let Some(bd) = &bd {
                    bd.process_incoming_once(now).await.unwrap();
                }
                if relay.inbox(&a_carrier).len() > before {
                    confirmed_at.push(second);
                }
                if second < lost_until {
                    relay.homes.lock().unwrap()[a_carrier.home].0.clear();
                }
                ad.process_incoming_once(now).await.unwrap();
                if ac.pending_outgoing(now).unwrap()[0].accepted_by(&bc.local_device_did()) {
                    known_at.get_or_insert(second);
                }
                tokio::time::advance(Duration::from_secs(1)).await;
            }
            assert_eq!(confirmed_at, expected);
            assert_eq!(known_at, Some(known));
            assert_eq!(bc.pending_product_handoffs().unwrap().len(), 1);
        }
    }

    /// The meeting point of Community. It runs like a process of its own, so
    /// that it can end as in a power cut: without a word to anybody.
    #[cfg(unix)]
    struct MeetingPoint {
        runtime: tokio::runtime::Runtime,
        running: (crate::carrier::CarrierNode, JoinedCollaborationNetwork),
    }

    #[cfg(unix)]
    impl MeetingPoint {
        async fn start(fixture: &Fixture, address: std::net::SocketAddr) -> Self {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let (key, root) = (fixture.device_key.clone(), fixture.data_root.clone());
            let profile = fixture.profile.clone();
            let running = runtime
                .spawn(async move {
                    let own = profile.profile().bootstrap_peers[0].node_id.clone();
                    let node =
                        crate::carrier::start_isolated_community_node(&key, root, address, &[own])
                            .await
                            .unwrap();
                    let carrier =
                        crate::carrier::CarrierGossipProvider::new(node.gossip_state.clone());
                    let network = join_collaboration_network(Arc::new(carrier), &profile)
                        .await
                        .unwrap();
                    (node, network)
                })
                .await
                .unwrap();
            Self { runtime, running }
        }

        async fn power_cut(self) {
            tokio::task::spawn_blocking(move || {
                self.runtime.shutdown_timeout(Duration::from_secs(5));
                drop(self.running);
            })
            .await
            .unwrap();
        }
    }

    /// A Home of Community with its own Carrier and the workers that Home runs.
    #[cfg(unix)]
    struct CommunityHome {
        fixture: Fixture,
        core: Arc<CollaborationCore>,
        node: crate::carrier::CarrierNode,
        carrier: Arc<crate::carrier::CarrierGossipProvider>,
        driver: Arc<CollaborationTransportDriver>,
        shutdown: tokio::sync::watch::Sender<bool>,
        worker: tokio::task::JoinHandle<()>,
    }

    #[cfg(unix)]
    impl CommunityHome {
        async fn start(owner: &Fixture) -> Self {
            let fixture = peer_fixture(owner);
            let core = fixture.core();
            let meeting_point = &fixture.profile.profile().bootstrap_peers[0].node_id;
            let node = crate::carrier::start_isolated_community_node(
                &fixture.device_key,
                fixture.data_root.clone(),
                "127.0.0.1:0".parse().unwrap(),
                std::slice::from_ref(meeting_point),
            )
            .await
            .unwrap();
            let carrier = Arc::new(crate::carrier::CarrierGossipProvider::new(
                node.gossip_state.clone(),
            ));
            let driver = Arc::new(fixture.driver(core.clone(), carrier.clone()).await);
            let (shutdown, stopping) = tokio::sync::watch::channel(false);
            let worker = tokio::spawn({
                let (core, driver) = (core.clone(), driver.clone());
                async move {
                    let mut stopped = stopping.clone();
                    let started = Instant::now();
                    let posts = async {
                        loop {
                            let now = NOW + started.elapsed().as_secs();
                            let _ = driver.retry_outgoing_once(now).await;
                            let _ = driver.process_incoming_once(now).await;
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    };
                    tokio::select! {
                        _ = stopped.changed() => {}
                        _ = posts => {}
                        () = crate::collaboration_startup::run_community_bootstrap_worker(
                            stopping,
                            core.community_membership().subscribe(),
                            driver.community_link(),
                        ) => {}
                    }
                }
            });
            Self {
                fixture,
                core,
                node,
                carrier,
                driver,
                shutdown,
                worker,
            }
        }

        fn id(&self) -> String {
            self.node.endpoint.id().to_string()
        }

        /// Both Homes know each other, like two contacts.
        async fn meet(&self, other: &Self) {
            let address = other.node.endpoint.bound_sockets()[0];
            let endpoint = iroh::EndpointAddr::from(other.node.endpoint.id()).with_ip_addr(address);
            let ticket =
                serde_json::to_vec(&serde_json::json!({"topic":null,"endpoints":[endpoint]}))
                    .unwrap();
            let ticket = data_encoding::BASE32_NOPAD
                .encode(&ticket)
                .to_ascii_lowercase();
            let topic = self.driver.community_link().topic_for_test();
            for request in [
                serde_json::json!({"op":"remember_peer", "ticket":ticket}),
                serde_json::json!({"op":"gossip_join_peers", "topic":topic, "peers":[other.id()]}),
            ] {
                let reply = self.carrier.send_raw(&request).await.unwrap();
                assert_eq!(reply["status"], "ok", "{reply}");
            }
        }

        async fn lists(&self, peer: &str) -> bool {
            let peers = self.driver.community_link().topic_peers().await.unwrap();
            peers.peers.iter().any(|listed| listed == peer)
        }

        fn post(&self, text: &str) -> String {
            let request = text.replace(' ', "-");
            let post = prepare_outgoing(&self.core, &request, serde_json::json!({"body":text}));
            self.core
                .acknowledge_outgoing_product_projection(post.envelope_sha256())
                .unwrap();
            post.envelope_sha256().to_string()
        }

        fn confirmed(&self, post: &str) -> bool {
            let pending = self.core.pending_outgoing(NOW).unwrap();
            pending
                .iter()
                .any(|own| own.envelope_sha256() == post && own.remote_acceptance_recorded())
        }

        fn has(&self, post: &str) -> bool {
            let arrived = self.core.pending_product_handoffs().unwrap();
            arrived
                .iter()
                .any(|one| one.authorized_message().message().envelope_sha256() == post)
        }

        async fn stop(self) {
            let _ = self.shutdown.send(true);
            self.worker.await.unwrap();
            drop(self.driver);
            self.node.shutdown().await;
            drop(self.fixture);
        }
    }

    /// Waits for something that several Homes do in real time.
    #[cfg(unix)]
    async fn within<F: std::future::Future<Output = bool>>(
        seconds: u64,
        what: &str,
        test: impl Fn() -> F,
    ) {
        let done = tokio::time::timeout(Duration::from_secs(seconds), async {
            while !test().await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        assert!(done.await.is_ok(), "not within {seconds} s: {what}");
    }

    /// The meeting point is gone in a power cut and back at once. Homes that
    /// were there did not hear its end and list it still; Homes that come now
    /// find the new one. What both sides wrote in that time, each confirmed by
    /// a Home of its own side, reaches everybody when they are together again.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn posts_written_while_the_meeting_point_was_new_reach_both_sides() {
        let address = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let (seed, _) = generate_keypair();
        let mut place = bootstrap_fixture_at(&seed, Some(address));
        place.device_key = seed;
        let meeting_point = place.profile.profile().bootstrap_peers[0].node_id.clone();
        let meeting_point = meeting_point.as_str();
        let old = MeetingPoint::start(&place, address).await;
        let (a, b) = (
            CommunityHome::start(&place).await,
            CommunityHome::start(&place).await,
        );
        a.meet(&b).await;
        b.meet(&a).await;
        within(20, "A and B are in Community", || async {
            a.lists(meeting_point).await
                && b.lists(meeting_point).await
                && a.lists(&b.id()).await
                && b.lists(&a.id()).await
        })
        .await;

        old.power_cut().await;
        let new = MeetingPoint::start(&place, address).await;
        let (c, d) = (
            CommunityHome::start(&place).await,
            CommunityHome::start(&place).await,
        );
        within(10, "C and D are in Community", || async {
            c.lists(meeting_point).await && d.lists(meeting_point).await
        })
        .await;
        assert!(
            a.lists(meeting_point).await && b.lists(meeting_point).await,
            "A and B did not hear that their meeting point is a new one"
        );
        let (from_a, from_c) = (a.post("written by A"), c.post("written by C"));
        within(10, "each side confirms its own post", || async {
            a.confirmed(&from_a) && b.has(&from_a) && c.confirmed(&from_c) && d.has(&from_c)
        })
        .await;
        assert!(
            ![&c, &d].iter().any(|home| home.has(&from_a))
                && ![&a, &b].iter().any(|home| home.has(&from_c)),
            "the two sides were apart when the posts were written"
        );

        within(120, "the posts reached the other side", || async {
            c.has(&from_a) && d.has(&from_a) && a.has(&from_c) && b.has(&from_c)
        })
        .await;
        // The same Homes and the same meeting point carry Marketplace.
        let publisher = crate::publisher_key::open_publisher_key(&a.fixture.data_root).unwrap();
        let offer = crate::marketplace_capsule_discovery::offer_for_test(&publisher);
        let from = crate::carrier::market(&a.node.endpoint).await.unwrap();
        let to = crate::carrier::market(&c.node.endpoint).await.unwrap();
        within(60, "an app of A reached Marketplace of C", || async {
            from.tell_for_test(&offer).await;
            !to.0.lock().await.entries().is_empty()
        })
        .await;
        for home in [a, b, c, d] {
            home.stop().await;
        }
        new.power_cut().await;
    }
}
