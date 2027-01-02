//! Bob's Home stops and starts again between the moment it confirms a message
//! of Alice's and the moment Bob's Chat shows it. Each start of Bob's Home has
//! nothing but its folder.

use super::view::{ChatDetails, FriendChat, MessageState};
use super::waiting::DirectExtras;
use super::*;
use crate::collaboration_discovery_runtime::tests::{direct_peer_pair, DirectPeerPair};
use elastos_common::durable_file::stop_after;
use elastos_runtime::provider::ProviderCarrierInvoker;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DAY: u64 = 24 * 60 * 60;

/// The way from Alice's Home to the one of Bob's that runs now.
struct Way {
    alice_device: String,
    bob: Mutex<CollaborationDirectMessageService>,
    lose_receipts: AtomicBool,
    /// Bob's Home stops at this step on its disk while it takes the next one in.
    stops_at: Mutex<Option<u32>>,
    /// Whether the last one that was to stop got through all its steps.
    whole: AtomicBool,
    clock: AtomicU64,
    deliveries: AtomicU64,
}

#[async_trait::async_trait]
impl ProviderCarrierInvoker for Way {
    async fn invoke_carrier_provider(
        &self,
        _route: &ProviderCarrierRoute,
        invocation: &ProviderInvocation,
        mut request: Value,
    ) -> Result<Value, ProviderError> {
        request
            .as_object_mut()
            .unwrap()
            .remove("_runtime_invocation");
        let bob = self.bob.lock().unwrap().clone();
        if invocation.op != DIRECT_MESSAGE_PROVIDER_OP {
            return Ok(bob.answer_friends_home(request, &self.alice_device).await);
        }
        self.deliveries.fetch_add(1, Ordering::SeqCst);
        let envelope = decode(request["message"].as_str().unwrap(), "message").unwrap();
        let now = self.clock.load(Ordering::SeqCst);
        let receive = || bob.receive(&envelope, &self.alice_device, now);
        let stops_at = self.stops_at.lock().unwrap().take();
        let answer = match stops_at {
            Some(steps) => {
                let mut answer = Ok(Vec::new());
                let whole = stop_after(steps, || answer = receive()).is_some();
                self.whole.store(whole, Ordering::SeqCst);
                answer
            }
            None => receive(),
        };
        let gone = || ProviderError::Unavailable("no answer".to_string());
        let receipt = answer.map_err(|_| gone())?;
        if self.lose_receipts.load(Ordering::SeqCst) {
            return Err(gone());
        }
        Ok(json!({"status": "ok", "receipt": encode(&receipt)}))
    }
}

struct Homes {
    _temp: tempfile::TempDir,
    pair: DirectPeerPair,
    way: Arc<Way>,
    alice: CollaborationDirectMessageService,
    bob: CollaborationDirectMessageService,
    bobs_registry: Arc<ProviderRegistry>,
    now: u64,
}

async fn bobs_start(
    pair: &DirectPeerPair,
) -> (CollaborationDirectMessageService, Arc<ProviderRegistry>) {
    let registry = Arc::new(ProviderRegistry::new());
    let network = pair.service_b.network_profile();
    let bob = CollaborationDirectMessageService::new(pair.key_b.clone(), network, registry.clone())
        .await
        .unwrap();
    bob.register_verified_context_for_test(pair.store_b.clone(), pair.profile_b.clone())
        .unwrap();
    (bob, registry)
}

impl Homes {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let alice = pair.service_a.direct_message_service();
        let (bob, bobs_registry) = bobs_start(&pair).await;
        let now = now_ts();
        let way = Arc::new(Way {
            alice_device: crate::crypto::encode_signing_key_did(&pair.key_a),
            bob: Mutex::new(bob.clone()),
            lose_receipts: AtomicBool::new(false),
            stops_at: Mutex::new(None),
            whole: AtomicBool::new(false),
            clock: AtomicU64::new(now),
            deliveries: AtomicU64::new(0),
        });
        pair.registry_a.set_carrier_invoker(way.clone()).await;
        Self {
            _temp: temp,
            pair,
            way,
            alice,
            bob,
            bobs_registry,
            now,
        }
    }

    /// Bob's Home ends, and a new one starts on the same folder.
    async fn starts_bob_again(&mut self) {
        let (bob, registry) = bobs_start(&self.pair).await;
        assert!(!Arc::ptr_eq(&bob.inner, &self.bob.inner));
        *self.way.bob.lock().unwrap() = bob.clone();
        (self.bob, self.bobs_registry) = (bob, registry);
    }

    async fn starts_bob_twice(&mut self) {
        self.starts_bob_again().await;
        self.starts_bob_again().await;
    }

    fn alices_context(&self) -> DirectContext {
        let did = &self.pair.profile_a.document().profile_did;
        self.alice.context(did, self.now).unwrap()
    }

    fn bobs_store(&self) -> Arc<DirectMessageStore> {
        let did = &self.pair.profile_b.document().profile_did;
        self.bob.context(did, self.now).unwrap().message_store
    }

    fn bobs_chat(&self) -> FriendChat {
        let pair = &self.pair;
        self.bob
            .chat(&pair.store_b, &pair.profile_b, &pair.conversation_id)
            .unwrap()
    }

    fn bobs(&self) -> ChatDetails {
        self.bobs_chat().details(None, self.now).unwrap()
    }

    fn alices(&self) -> ChatDetails {
        let pair = &self.pair;
        let chat = self
            .alice
            .chat(&pair.store_a, &pair.profile_a, &pair.conversation_id);
        chat.unwrap().details(None, self.now).unwrap()
    }

    fn at(&mut self, now: u64) {
        self.now = now;
        self.way.clock.store(now, Ordering::SeqCst);
    }

    async fn writes(&mut self, id: &str) -> DirectDeliveryStatus {
        self.at(self.now + 1);
        let intent = DirectSendIntent {
            request_id: id,
            conversation_id: &self.pair.conversation_id,
            text: id,
            retry_existing: false,
            now: self.now,
        };
        let context = self.alices_context();
        self.alice
            .send_with_context(&context, intent, DirectExtras::default())
            .await
            .unwrap()
    }

    /// Alice's Home tries again what waits.
    async fn tries_again(&mut self, later: u64) {
        self.at(self.now + later);
        let conversation = &self.pair.conversation_id;
        while self.alice.is_delivering(conversation) {
            tokio::task::yield_now().await;
        }
        self.alice.heard_from(conversation);
        self.alice.deliver_waiting_to_the_end(self.now).await;
    }

    fn loses_receipts(&self, lose: bool) {
        self.way.lose_receipts.store(lose, Ordering::SeqCst);
    }

    fn deliveries(&self) -> u64 {
        self.way.deliveries.load(Ordering::SeqCst)
    }

    fn envelope(&self, id: &str) -> Vec<u8> {
        let store = self.alices_context().message_store;
        store.sent_message(id).unwrap().unwrap().envelope
    }

    /// Alice's ticks, one for each message that she wrote.
    fn ticks(&self, wanted: MessageState, count: usize) {
        let ticks: Vec<_> = self.alices().messages.iter().map(|it| it.state).collect();
        assert_eq!(ticks, vec![wanted; count]);
    }

    /// Bob's Chat has each of these once, in their order.
    fn has(&self, ids: &[&str]) -> ChatDetails {
        let bobs = self.bobs();
        let texts: Vec<_> = bobs.messages.iter().map(|it| it.text.as_str()).collect();
        assert_eq!(texts, ids);
        assert!(bobs
            .messages
            .iter()
            .all(|it| it.state == MessageState::Received));
        assert_eq!(self.bobs_store().records().unwrap().len(), ids.len());
        bobs
    }

    /// Bob has answered the notice in his Inbox, and the next message makes a new one.
    fn answers_the_notice(&self) {
        let action =
            crate::notifications::direct_message_notification_action_id(&self.pair.conversation_id);
        let store = &self.pair.store_b;
        let bob = Some(store.local_profile_did());
        crate::notifications::mark_acted_for_action(store.data_root(), bob, &action).unwrap();
        assert!(!self.has_a_notice());
    }

    fn has_a_notice(&self) -> bool {
        let store = &self.pair.store_b;
        crate::notifications::unread_direct_message_conversations(
            store.data_root(),
            store.local_profile_did(),
        )
        .unwrap()
        .contains(&self.pair.conversation_id)
    }

    /// Bob has the conversation in front of him, as Chat tells Home.
    fn reads(&self) -> Result<(), DirectApiError> {
        let chat = self.bobs_chat();
        let details = chat.details(None, self.now)?;
        let seen = details.messages.iter().map(|it| &*it.request_id).collect();
        chat.mark_seen(&seen, true)
    }
}

/// How far Bob's Chat came before his Home stopped.
#[derive(Debug, Clone, Copy)]
enum Came {
    /// Nobody opened Chat.
    Closed,
    /// Chat shows the list of conversations.
    List,
    /// Chat has the messages, and Home has not noted yet that Bob saw them.
    Shown,
    /// Home noted that Bob saw them.
    Seen,
}

/// Alice's ticks stay true, and Bob's Chat has each message once, at whichever
/// step between the confirmation and the reading his Home stops, also twice.
#[tokio::test]
async fn a_confirmed_message_is_there_once_after_a_start_at_each_step_before_it_is_read() {
    for came in [Came::Closed, Came::List, Came::Shown, Came::Seen] {
        for ids in [&["m-1"][..], &["m-1", "m-2", "m-3"][..]] {
            let mut homes = Homes::new().await;
            for id in ids {
                assert_eq!(homes.writes(id).await, DirectDeliveryStatus::ReceiptSettled);
            }
            let before = homes.alices();
            match came {
                Came::Closed => {}
                Came::List => {
                    let pair = &homes.pair;
                    let list = homes.bob.chat_overview(&pair.store_b, &pair.profile_b);
                    assert_eq!(list.unwrap().conversations[0].unread, ids.len());
                }
                Came::Shown => assert_eq!(homes.has(ids).unread, ids.len()),
                Came::Seen => homes.reads().unwrap(),
            }
            let unread = match came {
                Came::Seen => 0,
                _ => ids.len(),
            };
            for start in 1..=2 {
                homes.starts_bob_again().await;
                homes.tries_again(60).await;
                assert_eq!(homes.deliveries(), ids.len() as u64, "{came:?}");
                homes.ticks(MessageState::Arrived, ids.len());
                let arrived = |details: &ChatDetails| {
                    let all = details.messages.iter();
                    all.map(|it| it.arrived_at).collect::<Vec<_>>()
                };
                assert_eq!(arrived(&homes.alices()), arrived(&before), "{came:?}");
                assert_eq!(homes.has(ids).unread, unread, "{came:?}, start {start}");
            }
            homes.reads().unwrap();
            homes.starts_bob_twice().await;
            assert_eq!(homes.has(ids).unread, 0, "{came:?}");
            homes.ticks(MessageState::Arrived, ids.len());
        }
    }
}

/// The confirmation is lost on its way. Bob's Home starts again, and Alice's
/// sends the message again, in the same envelope or in a new one. Bob has it
/// once, whether he has read it meanwhile or not.
#[tokio::test]
async fn a_lost_confirmation_and_a_new_start_bring_no_second_message() {
    for later in [60, 2 * DAY] {
        for read_meanwhile in [false, true] {
            let mut homes = Homes::new().await;
            homes.loses_receipts(true);
            let ids = ["m-1", "m-2"];
            for id in ids {
                assert_eq!(homes.writes(id).await, DirectDeliveryStatus::Pending);
            }
            homes.tries_again(1).await;
            homes.ticks(MessageState::Waiting, 2);
            homes.has(&ids[..1]);
            if read_meanwhile {
                homes.reads().unwrap();
            }
            let first = homes.envelope("m-1");
            homes.starts_bob_twice().await;
            homes.tries_again(later).await;
            homes.ticks(MessageState::Waiting, 2);
            homes.has(&ids[..1]);
            assert_eq!(homes.envelope("m-1") == first, later < DAY);

            homes.starts_bob_twice().await;
            homes.loses_receipts(false);
            let sent = homes.deliveries();
            homes.tries_again(60).await;
            assert_eq!(homes.deliveries(), sent + 2);
            homes.ticks(MessageState::Arrived, 2);
            let unread = if read_meanwhile { 1 } else { 2 };
            assert_eq!(homes.has(&ids).unread, unread);
            homes.starts_bob_twice().await;
            assert_eq!(homes.has(&ids).unread, unread);
            homes.ticks(MessageState::Arrived, 2);
        }
    }
}

/// Bob's Home stops at each step on its disk while it takes a message in. What
/// it confirmed is there. When Alice's Home sends it again, Bob's confirms it
/// only once what it found lasts, also when it stopped before it stored its
/// confirmation, and also when the message comes in a new envelope. Whenever Alice
/// has her ticks, Bob is told that something new is there.
#[tokio::test]
async fn a_stop_at_each_step_of_taking_a_message_in_confirms_only_what_lasts() {
    stops_at_each_step_of_taking_a_message_in(60).await;
}

/// The same when the two Homes meet again only after two days. The message has a new
/// envelope then, the first one has run out, and what Alice wrote later arrives, too.
#[tokio::test]
async fn a_message_that_was_cut_before_its_receipt_holds_up_nothing_two_days_later() {
    stops_at_each_step_of_taking_a_message_in(2 * DAY).await;
}

async fn stops_at_each_step_of_taking_a_message_in(later: u64) {
    let mut homes = Homes::new().await;
    let mut ids: Vec<String> = Vec::new();
    let mut without_receipt = 0;
    for steps in 0.. {
        assert!(steps < 40, "taking a message in never ends");
        let id = format!("m-{steps}");
        homes.answers_the_notice();
        *homes.way.stops_at.lock().unwrap() = Some(steps);
        let status = homes.writes(&id).await;
        let whole = homes.way.whole.load(Ordering::SeqCst);
        ids.push(id.clone());
        let all: Vec<&str> = ids.iter().map(String::as_str).collect();
        let envelope = homes.envelope(&id);
        let hash = collaboration_message_envelope_sha256(&envelope);
        homes.starts_bob_twice().await;
        if status == DirectDeliveryStatus::ReceiptSettled {
            // Both ticks at the friend, and here it is new.
            assert_eq!(homes.has(&all).unread, all.len(), "step {steps}");
            assert!(homes.has_a_notice(), "step {steps}");
            homes.ticks(MessageState::Arrived, all.len());
        } else {
            let store = homes.bobs_store();
            let found = store.records().unwrap().len() == all.len();
            if found && store.receipt(&hash).unwrap().is_none() {
                without_receipt += 1;
            }
            let pair = &homes.pair;
            let content = DirectMessageContent {
                request_id: id.clone(),
                text: id.clone(),
                written_at: Some(homes.now),
                ..DirectMessageContent::default()
            };
            let again = prepare_direct_content(
                &pair.key_a,
                &pair.service_a.network_profile(),
                &pair.profile_a,
                (
                    &pair.conversation_id,
                    &pair.profile_b.document().profile_did,
                ),
                &content,
                homes.now + 1,
            )
            .unwrap();
            for envelope in [&envelope, &again] {
                let mut answer = Ok(Vec::new());
                let device = &homes.way.alice_device;
                let _ = stop_after(0, || {
                    answer = homes.bob.receive(envelope, device, homes.now + 1);
                });
                assert!(answer.is_err(), "step {steps}: confirmed what may not last");
            }
            homes.tries_again(later).await;
            assert_eq!(homes.has(&all).unread, all.len(), "step {steps}");
            assert!(homes.has_a_notice(), "step {steps}");
            homes.ticks(MessageState::Arrived, all.len());
        }
        if whole {
            assert_eq!(status, DirectDeliveryStatus::ReceiptSettled);
            assert!(steps >= 8, "confirmed after {steps} steps on the disk");
            break;
        }
    }
    assert!(without_receipt > 0, "no stop came before the receipt");
}

/// Bob's Home stops at each step on its disk while it takes a message in, and Bob reads
/// what is marked as new before Alice's Home sends it again. It is not new twice.
#[tokio::test]
async fn a_message_that_was_read_before_its_receipt_is_not_new_again() {
    let mut homes = Homes::new().await;
    let mut read_early = 0;
    for steps in 0.. {
        assert!(steps < 40, "taking a message in never ends");
        homes.answers_the_notice();
        *homes.way.stops_at.lock().unwrap() = Some(steps);
        let status = homes.writes(&format!("m-{steps}")).await;
        let whole = homes.way.whole.load(Ordering::SeqCst);
        homes.starts_bob_twice().await;
        let told = homes.bobs().unread == 1;
        if told {
            homes.reads().unwrap();
            homes.answers_the_notice();
            read_early += u32::from(status == DirectDeliveryStatus::Pending);
        }
        homes.tries_again(60).await;
        homes.ticks(MessageState::Arrived, steps as usize + 1);
        assert_eq!(homes.bobs().unread, usize::from(!told), "step {steps}");
        assert_eq!(homes.has_a_notice(), !told, "step {steps}");
        homes.reads().unwrap();
        if whole {
            break;
        }
    }
    assert!(
        read_early > 0,
        "no stop came between the mark and the receipt"
    );
}

/// Alice's Home stops at each step on its disk while it keeps plain words that she
/// sends, and Bob's is off for two days. What Home kept goes on waiting for him.
#[tokio::test]
async fn plain_words_that_were_cut_while_sent_wait_until_they_arrive() {
    let mut homes = Homes::new().await;
    let mut kept = 0;
    for steps in 0.. {
        assert!(steps < 40, "keeping a message never ends");
        homes.at(homes.now + 1);
        let id = format!("m-{steps}");
        let store = homes.alices_context().message_store;
        let before = store.records().unwrap().len();
        let content = DirectMessageContent {
            request_id: id.clone(),
            text: id.clone(),
            ..DirectMessageContent::default()
        };
        let whole = stop_after(steps, || {
            let pair = &homes.pair;
            let friend = &pair.profile_b.document().profile_did;
            let intent = DirectMessageIntent {
                request_id: &id,
                conversation_id: &pair.conversation_id,
                recipient_profile_did: friend,
                text: &id,
            };
            store.claim_outgoing_intent(intent, false, homes.now, |_| {
                prepare_direct_content(
                    &pair.key_a,
                    &pair.service_a.network_profile(),
                    &pair.profile_a,
                    (&pair.conversation_id, friend),
                    &content,
                    homes.now,
                )
            })
        })
        .is_some();
        if store.records().unwrap().len() > before {
            kept += 1;
            homes.at(homes.now + 2 * DAY);
            let state = homes.alices().messages.last().unwrap().state;
            assert_eq!(state, MessageState::Waiting, "step {steps}");
        }
        // Alice's Home starts again and knows only what is on its disk.
        *homes.alice.inner.waiting.lock().unwrap() = Default::default();
        homes.tries_again(60).await;
        homes.ticks(MessageState::Arrived, kept);
        assert_eq!(homes.bobs().messages.len(), kept, "step {steps}");
        assert!(store.notes().unwrap().waiting.is_empty(), "step {steps}");
        if whole {
            break;
        }
    }
    assert!(kept > 1, "no stop after the message was kept");
}

/// Bob's Home stops at each step on its disk while it notes that he read his
/// messages. Each of them is there once afterwards.
#[tokio::test]
async fn a_stop_at_each_step_of_reading_keeps_each_message_once() {
    let mut homes = Homes::new().await;
    let mut ids: Vec<String> = Vec::new();
    for steps in 0.. {
        assert!(steps < 20, "noting a read never ends");
        for number in 0..2 {
            let id = format!("m-{steps}-{number}");
            assert_eq!(
                homes.writes(&id).await,
                DirectDeliveryStatus::ReceiptSettled
            );
            ids.push(id);
        }
        let all: Vec<&str> = ids.iter().map(String::as_str).collect();
        let whole = stop_after(steps, || homes.reads());
        homes.starts_bob_twice().await;
        let unread = homes.has(&all).unread;
        match whole {
            Some(read) => {
                read.unwrap();
                assert_eq!(unread, 0);
                assert!(steps >= 4, "read after {steps} steps on the disk");
                break;
            }
            None => assert!(unread == 0 || unread == 2, "step {steps}: {unread}"),
        }
        homes.reads().unwrap();
        homes.starts_bob_again().await;
        assert_eq!(homes.has(&all).unread, 0);
        homes.ticks(MessageState::Arrived, all.len());
    }
}

/// Bob deleted a message whose confirmation was lost. After a start, his Home
/// confirms it only once the note of the deletion lasts, and keeps it deleted.
#[tokio::test]
async fn a_deleted_message_stays_deleted_after_a_lost_confirmation_and_a_new_start() {
    let mut homes = Homes::new().await;
    homes.loses_receipts(true);
    assert_eq!(homes.writes("m-1").await, DirectDeliveryStatus::Pending);
    let id = homes.has(&["m-1"]).messages[0].message_id.clone();
    homes.bobs_chat().delete(&id).unwrap();
    homes.starts_bob_twice().await;
    let envelope = homes.envelope("m-1");
    let mut answer = Ok(Vec::new());
    let device = &homes.way.alice_device;
    let _ = stop_after(0, || {
        answer = homes.bob.receive(&envelope, device, homes.now)
    });
    assert!(answer.is_err(), "confirmed what may not last");
    homes.loses_receipts(false);
    homes.tries_again(60).await;
    homes.ticks(MessageState::Arrived, 1);
    homes.starts_bob_twice().await;
    homes.has(&[]);
}
