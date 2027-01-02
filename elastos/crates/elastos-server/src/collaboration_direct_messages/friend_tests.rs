//! Two Homes that write to each other: Alice writes, Bob's Home is on or off.
#![cfg(unix)]

use super::content::{DirectFile, ANY_FILE, MAX_FILE_BYTES};
use super::files::{Whose, PART_BYTES};
use super::notes::{QuietHours, Waiting, MAX_TOLD, NOTES_OBJECT};
use super::receive::{FilePart, ABLE_OP, FILE_PART_OP};
use super::view::{FriendChat, MessageState};
use super::waiting::{DirectExtras, WaitsFor};
use super::*;
use crate::auth::principal_object_io::writes;
use crate::collaboration_discovery_runtime::tests::{direct_peer_pair, DirectPeerPair};
use elastos_runtime::provider::ProviderCarrierInvoker;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DAY: u64 = 24 * 60 * 60;

/// The way to Bob's Home, which a test turns off, and makes older or forgetful.
struct WayToBob {
    alice_device: String,
    bob: CollaborationDirectMessageService,
    on: AtomicBool,
    older: AtomicBool,
    lose_receipts: AtomicBool,
    /// Calls that still go through before the way breaks off.
    calls_left: AtomicU64,
    clock: AtomicU64,
    calls: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ProviderCarrierInvoker for WayToBob {
    async fn invoke_carrier_provider(
        &self,
        _route: &ProviderCarrierRoute,
        invocation: &ProviderInvocation,
        mut request: serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        // Home's own stamp on the call, which `send_raw` takes off.
        request
            .as_object_mut()
            .unwrap()
            .remove("_runtime_invocation");
        self.calls.lock().unwrap().push(invocation.op.clone());
        let off = || ProviderError::Unavailable("no verified Carrier route".to_string());
        // What a peer's refusal reads like on the calling Home.
        let refused = || {
            ProviderError::Provider(format!(
                say!("server.carrier_provider_invocation_failed_errors"),
                errors = "ticket[0] provider_error"
            ))
        };
        let left = self.calls_left.load(Ordering::SeqCst);
        if !self.on.load(Ordering::SeqCst) || left == 0 {
            return Err(off());
        }
        self.calls_left.store(left - 1, Ordering::SeqCst);
        let older = self.older.load(Ordering::SeqCst);
        if invocation.op != DIRECT_MESSAGE_PROVIDER_OP {
            if older {
                return Err(refused());
            }
            return Ok(self
                .bob
                .answer_friends_home(request, &self.alice_device)
                .await);
        }
        let envelope = decode(request["message"].as_str().unwrap(), "message").unwrap();
        let message: SignedCollaborationMessage = serde_json::from_slice(&envelope).unwrap();
        if older
            && serde_json::from_value::<DirectMessagePayload>(message.payload.payload.clone())
                .is_err()
        {
            return Err(refused());
        }
        let now = self.clock.load(Ordering::SeqCst);
        let receipt = self
            .bob
            .receive(&envelope, &self.alice_device, now)
            .map_err(|_| refused())?;
        if self.lose_receipts.load(Ordering::SeqCst) {
            return Err(off());
        }
        Ok(serde_json::json!({"status": "ok", "receipt": encode(&receipt)}))
    }
}

struct Friends {
    _temp: tempfile::TempDir,
    pair: DirectPeerPair,
    way: Arc<WayToBob>,
    alice: CollaborationDirectMessageService,
    bob: CollaborationDirectMessageService,
    start: u64,
}

impl Friends {
    /// Bob's Home is off at first.
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let alice = pair.service_a.direct_message_service();
        let bob = pair.service_b.direct_message_service();
        let start = now_ts();
        let way = Arc::new(WayToBob {
            alice_device: crate::crypto::encode_signing_key_did(&pair.key_a),
            bob: bob.clone(),
            on: AtomicBool::new(false),
            older: AtomicBool::new(false),
            lose_receipts: AtomicBool::new(false),
            calls_left: AtomicU64::new(u64::MAX),
            clock: AtomicU64::new(start),
            calls: Mutex::new(Vec::new()),
        });
        pair.registry_a.set_carrier_invoker(way.clone()).await;
        Self {
            _temp: temp,
            pair,
            way,
            alice,
            bob,
            start,
        }
    }

    fn turn(&self, on: bool) {
        self.way.on.store(on, Ordering::SeqCst);
    }

    fn alices_chat(&self) -> FriendChat {
        self.alice
            .chat(
                &self.pair.store_a,
                &self.pair.profile_a,
                &self.pair.conversation_id,
            )
            .unwrap()
    }

    fn bobs_chat(&self) -> FriendChat {
        self.bob
            .chat(
                &self.pair.store_b,
                &self.pair.profile_b,
                &self.pair.conversation_id,
            )
            .unwrap()
    }

    /// The texts of these messages as Bob's Home puts them in order, when each
    /// came to it at the given time, in this order.
    fn bobs_places<'a>(
        messages: &[(&'a str, &SignedCollaborationMessage, u64)],
        saved: fn(u64) -> Saved,
    ) -> Vec<&'a str> {
        let mut order = MessageOrder::default();
        let mut placed: Vec<_> = messages
            .iter()
            .map(|(text, envelope, came)| {
                let message = &envelope.payload;
                let content = DirectMessageContent::of(message).unwrap();
                let at = content.stands_at(message.created_at);
                let chat = &message.conversation_id;
                (order.key(chat, true, at, saved(*came), &content), *text)
            })
            .collect();
        placed.sort_by_key(|(place, _)| *place);
        placed.into_iter().map(|(_, text)| text).collect()
    }

    /// What the older readers of Bob's Home show.
    fn bobs_summaries(&self, now: u64) -> Vec<String> {
        let (store, profile) = (&self.pair.store_b, &self.pair.profile_b);
        self.bob
            .message_summaries(store, profile, &self.pair.conversation_id, now)
            .unwrap()
            .into_iter()
            .map(|message| message.text)
            .collect()
    }

    fn context(
        &self,
        service: &CollaborationDirectMessageService,
        profile: &VerifiedCollaborationProfileDocument,
    ) -> DirectContext {
        service
            .context(&profile.document().profile_did, now_ts())
            .unwrap()
    }

    fn alices_store(&self) -> Arc<DirectMessageStore> {
        self.context(&self.alice, &self.pair.profile_a)
            .message_store
    }

    fn bobs_store(&self) -> Arc<DirectMessageStore> {
        self.context(&self.bob, &self.pair.profile_b).message_store
    }

    async fn write(
        &self,
        request_id: &str,
        text: &str,
        reply_to: Option<&str>,
        files: &[String],
        now: u64,
    ) -> Result<DirectDeliveryStatus, DirectApiError> {
        self.way.clock.store(now, Ordering::SeqCst);
        self.alice
            .send_with_context(
                &self.context(&self.alice, &self.pair.profile_a),
                DirectSendIntent {
                    request_id,
                    conversation_id: &self.pair.conversation_id,
                    text,
                    retry_existing: false,
                    now,
                },
                DirectExtras { reply_to, files },
            )
            .await
    }

    /// Home's own pass at this time, with no pause left over from an earlier try.
    async fn pass(&self, now: u64) {
        self.way.clock.store(now, Ordering::SeqCst);
        // A try that a send started ends first.
        while self.alice.is_delivering(&self.pair.conversation_id) {
            tokio::task::yield_now().await;
        }
        self.alice.heard_from(&self.pair.conversation_id);
        self.alice.deliver_waiting_to_the_end(now).await;
    }

    fn photo(&self, name: &str, length: usize) -> DirectFile {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
        bytes.extend((4..length).map(|index| (index / 251) as u8));
        let mut file = self.alices_chat().begin_file(name, self.start).unwrap();
        for chunk in bytes.chunks(70_001) {
            file.push(chunk).unwrap();
        }
        file.finish().unwrap()
    }

    fn calls(&self, op: &str) -> usize {
        let calls = self.way.calls.lock().unwrap();
        calls.iter().filter(|call| *call == op).count()
    }
}

#[tokio::test]
async fn a_message_waits_for_days_and_arrives_once_with_its_time_of_writing() {
    let friends = Friends::new().await;
    let start = friends.start;
    let sent = friends
        .write("m-1", "see you Saturday", None, &[], start)
        .await;
    assert_eq!(sent, Ok(DirectDeliveryStatus::Pending));
    let one_tick = |now: u64| {
        let details = friends.alices_chat().details(None, now).unwrap();
        assert_eq!(details.messages.len(), 1);
        let message = details.messages[0].clone();
        assert_eq!(message.state, MessageState::Waiting);
        assert_eq!(message.waits_for, Some(WaitsFor::FriendsHome));
        assert_eq!((message.at, message.arrived_at), (start, None));
    };
    one_tick(start);
    // Two days off, with tries in between. Nothing ends, and nothing is lost.
    friends.pass(start + DAY).await;
    friends.pass(start + 2 * DAY).await;
    one_tick(start + 2 * DAY);
    assert!(friends
        .bobs_chat()
        .details(None, start)
        .unwrap()
        .messages
        .is_empty());

    friends.turn(true);
    let arrives = start + 3 * DAY;
    friends.pass(arrives).await;
    let bobs = friends.bobs_chat().details(None, arrives).unwrap();
    assert_eq!(bobs.messages.len(), 1);
    assert_eq!(bobs.messages[0].text, "see you Saturday");
    assert_eq!(bobs.messages[0].written_at, Some(start));
    assert_eq!((bobs.messages[0].at, bobs.unread), (start, 1));
    assert_eq!(bobs.messages[0].arrived_at, Some(arrives));
    let alices = friends.alices_chat().details(None, arrives).unwrap();
    assert_eq!(alices.messages.len(), 1);
    assert_eq!(alices.messages[0].state, MessageState::Arrived);
    assert_eq!(alices.messages[0].arrived_at, Some(arrives));
    assert_eq!(alices.messages[0].at, start, "it keeps its place");
    assert!(friends.alices_store().notes().unwrap().waiting.is_empty());

    // Every older reader shows the same.
    let read = friends
        .alice
        .message_summaries(
            &friends.pair.store_a,
            &friends.pair.profile_a,
            &friends.pair.conversation_id,
            arrives,
        )
        .unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].delivery_state, "receipt_settled");
    assert_eq!(read[0].created_at, start);
    let calls = friends.calls(DIRECT_MESSAGE_PROVIDER_OP);
    friends.pass(arrives + 60).await;
    assert_eq!(friends.calls(DIRECT_MESSAGE_PROVIDER_OP), calls);
}

/// Two ticks need the receipt. Without it the message goes on waiting, and the
/// second envelope brings no second message.
#[tokio::test]
async fn a_lost_receipt_makes_no_tick_and_no_second_message() {
    let friends = Friends::new().await;
    friends.turn(true);
    friends.way.lose_receipts.store(true, Ordering::SeqCst);
    let start = friends.start;
    let sent = friends.write("m-1", "one", None, &[], start).await;
    assert_eq!(sent, Ok(DirectDeliveryStatus::Pending));
    assert_eq!(
        friends
            .bobs_chat()
            .details(None, start)
            .unwrap()
            .messages
            .len(),
        1
    );
    let state = |now| friends.alices_chat().details(None, now).unwrap().messages[0].state;
    assert_eq!(state(start), MessageState::Waiting);
    // The envelope runs out, and Home signs the message again.
    friends.pass(start + 2 * DAY).await;
    assert_eq!(state(start + 2 * DAY), MessageState::Waiting);
    friends.way.lose_receipts.store(false, Ordering::SeqCst);
    friends.pass(start + 4 * DAY).await;
    assert_eq!(state(start + 4 * DAY), MessageState::Arrived);
    let bobs = friends.bobs_chat().details(None, start + 4 * DAY).unwrap();
    assert_eq!((bobs.messages.len(), bobs.unread), (1, 1));
}

#[tokio::test]
async fn a_legacy_blank_message_is_refused_when_new_but_readable_and_acknowledged_when_stored() {
    let friends = Friends::new().await;
    let now = friends.start;
    let envelope = tests::legacy_blank_message(&friends.pair, now);
    let receive = || {
        friends
            .bob
            .receive(&envelope, &friends.way.alice_device, now)
    };
    let store = friends.bobs_store();
    assert_eq!(
        receive().unwrap_err().to_string(),
        "a direct message needs text or a file"
    );
    assert!(store.records().unwrap().is_empty());

    // The previous Home saved the message but stopped before saving its receipt.
    assert!(store.persist_message(&envelope, true, now).unwrap());
    let records = store.records().unwrap();
    assert_eq!(records.len(), 1);
    let signed: SignedCollaborationMessage =
        serde_json::from_slice(&records[0].envelope_bytes).unwrap();
    assert_eq!(DirectMessageContent::of(&signed.payload).unwrap().text, " ");
    assert_eq!(friends.bobs_summaries(now), ["Blank message"]);
    assert!(!receive().unwrap().is_empty());
    assert_eq!(store.records().unwrap().len(), 1);
    let details = friends.bobs_chat().details(None, now).unwrap();
    assert_eq!(details.messages[0].text, "Blank message");
}

#[tokio::test]
async fn a_legacy_blank_message_leaves_the_queue_without_blocking_the_next_message() {
    for delay in [1, DAY + 1] {
        let friends = Friends::new().await;
        let start = friends.start;
        let store = friends.alices_store();
        let envelope = tests::legacy_blank_message(&friends.pair, start);
        assert!(store.persist_message(&envelope, false, start).unwrap());
        store
            .note_waiting(Waiting {
                request_id: "m-1".into(),
                conversation_id: friends.pair.conversation_id.clone(),
                written_at: start,
                needs_newer_home: false,
                behind: None,
            })
            .unwrap();
        let now = start + delay;
        friends.turn(true);
        friends.write("m-2", "hello", None, &[], now).await.unwrap();
        friends.pass(now).await;
        assert_eq!(friends.bobs_summaries(now), ["hello"]);
        assert_eq!(friends.calls(DIRECT_MESSAGE_PROVIDER_OP), 1);
        assert!(store.notes().unwrap().waiting.is_empty());
        let details = friends.alices_chat().details(None, now).unwrap();
        assert_eq!(details.messages[0].state, MessageState::Ended);
        assert_eq!(details.messages[0].waits_for, None);
        assert_eq!(details.messages[1].state, MessageState::Arrived);
        let messages = friends
            .alices_chat()
            .details(None, start + DAY + 1)
            .unwrap()
            .messages;
        assert_eq!(messages[0].state, MessageState::Ended);
        assert_eq!(messages[1].state, MessageState::Arrived);
    }
}

#[tokio::test]
async fn a_stop_after_deleting_a_waiting_message_cannot_send_it() {
    use elastos_common::durable_file::stop_after;

    let friends = Friends::new().await;
    let now = friends.start;
    friends.write("m-1", "first", None, &[], now).await.unwrap();
    let chat = friends.alices_chat();
    let first = chat.details(None, now).unwrap().messages[0]
        .message_id
        .clone();
    // The deletion note reached disk. The history still has the message.
    assert!(stop_after(4, || chat.delete(&first)).is_none());
    assert!(friends
        .alices_chat()
        .details(None, now)
        .unwrap()
        .messages
        .is_empty());
    assert_eq!(friends.alices_store().records().unwrap().len(), 1);
    friends
        .write("m-2", "second", None, &[], now)
        .await
        .unwrap();
    friends.turn(true);
    friends
        .alice
        .retry_pending(&friends.pair.profile_a.document().profile_did, now)
        .await
        .unwrap();
    friends.pass(now).await;
    assert_eq!(friends.bobs_summaries(now), ["second"]);
}

/// What a stop left of a deletion is not signed again, and goes from the disk
/// with the next one, its photo too.
#[tokio::test]
async fn the_next_deletion_takes_along_what_a_stop_left() {
    use elastos_common::durable_file::stop_after;

    let friends = Friends::new().await;
    let start = friends.start;
    let photo = friends.photo("beach.jpg", 5_000);
    let (files, none): (&[String], &[String]) = (std::slice::from_ref(&photo.id), &[]);
    // Each in a second of its own, so that they stand in this order.
    for (request, words, files, at) in [
        ("m-1", "first", files, start),
        ("m-2", "second", none, start + 1),
        ("m-3", "third", none, start + 2),
    ] {
        let sent = friends.write(request, words, None, files, at).await;
        sent.unwrap();
    }
    let now = start + 2;
    let chat = friends.alices_chat();
    let shown = chat.details(None, now).unwrap().messages;
    let store = friends.alices_store();
    let folder = store
        .files_folder_for_test(&friends.pair.conversation_id, Whose::Own)
        .join(&photo.id);
    let again = |request: &str| {
        let envelope = store.sent_message(request).unwrap().unwrap().envelope;
        let signed = store.sign_again(request, &envelope, now, MAX_DIRECT_MESSAGES);
        signed.unwrap()
    };
    assert!(again("m-1"));
    assert!(stop_after(4, || chat.delete(&shown[0].message_id)).is_none());
    assert_eq!(store.records().unwrap().len(), 3);
    assert!(folder.exists());
    assert!(!again("m-1") && again("m-2"));

    chat.delete(&shown[1].message_id).unwrap();
    assert_eq!(store.records().unwrap().len(), 1);
    assert!(!folder.exists());
    let left = chat.details(None, now).unwrap().messages;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].text, "third");
}

/// The notes say which messages the person deleted. While Home cannot read them,
/// one of those that wait could be such a message, so none goes out, and Chat
/// says why. When they are back, the words go out in their order.
#[tokio::test]
async fn nothing_goes_out_while_the_notes_cannot_be_read() {
    use elastos_common::durable_file::stop_after;

    let friends = Friends::new().await;
    let now = friends.start;
    let alice = &friends.pair.profile_a.document().profile_did;
    let store = friends.alices_store();
    for (request, words) in [("m-1", "taken back"), ("m-2", "first"), ("m-3", "second")] {
        let sent = friends.write(request, words, None, &[], now).await;
        sent.unwrap();
    }
    // Home stopped in the middle of deleting this one: only the notes know it.
    let chat = friends.alices_chat();
    let first = chat.details(None, now).unwrap().messages[0]
        .message_id
        .clone();
    assert!(stop_after(4, || chat.delete(&first)).is_none());
    let kept = store.read_chat_object(NOTES_OBJECT).unwrap().unwrap();
    store.write_chat_object(NOTES_OBJECT, b"{}").unwrap();
    friends.turn(true);
    assert!(friends.alice.retry_pending(alice, now).await.is_err());
    friends.pass(now).await;
    assert!(friends.bobs_summaries(now).is_empty());
    let issue = Some(DirectDeliveryIssue::ChatNotesUnreadable);
    // Also when Home would have to sign the message again to send it.
    for now in [now, now + 3 * DAY] {
        let shown = friends.alices_chat().details(None, now).unwrap();
        assert_eq!(shown.messages.len(), 3);
        for message in shown.messages {
            assert_eq!(
                (message.state, message.issue),
                (MessageState::Waiting, issue)
            );
        }
    }
    let notes = store.read_chat_object(NOTES_OBJECT).unwrap().unwrap();
    assert_eq!(notes, b"{}", "what cannot be read is not written over");

    store.write_chat_object(NOTES_OBJECT, &kept).unwrap();
    friends.pass(now).await;
    assert_eq!(friends.bobs_summaries(now), ["first", "second"]);
    let shown = friends.alices_chat().details(None, now).unwrap();
    assert_eq!(shown.messages.len(), 2);
    for message in shown.messages {
        assert_eq!(
            (message.state, message.issue),
            (MessageState::Arrived, None)
        );
    }
}

#[tokio::test]
async fn a_deleted_message_is_not_sent_again_under_its_request() {
    use elastos_common::durable_file::stop_after;

    for stopped in [true, false] {
        let friends = Friends::new().await;
        let now = friends.start;
        friends.write("m-1", "first", None, &[], now).await.unwrap();
        let chat = friends.alices_chat();
        let first = chat.details(None, now).unwrap().messages[0]
            .message_id
            .clone();
        if stopped {
            assert!(stop_after(4, || chat.delete(&first)).is_none());
        } else {
            chat.delete(&first).unwrap();
        }
        let store = friends.alices_store();
        let kept = store.records().unwrap().len();
        assert_eq!(kept, usize::from(stopped));
        friends.turn(true);
        for retry_existing in [false, true] {
            let again = friends
                .alice
                .send_with_context(
                    &friends.context(&friends.alice, &friends.pair.profile_a),
                    DirectSendIntent {
                        request_id: "m-1",
                        conversation_id: &friends.pair.conversation_id,
                        text: "first",
                        retry_existing,
                        now,
                    },
                    DirectExtras::default(),
                )
                .await;
            assert_eq!(again, Err(DirectApiError::RetryUnavailable));
        }
        friends.pass(now).await;
        assert!(friends.bobs_summaries(now).is_empty());
        assert!(store.notes().unwrap().waiting.is_empty());
        assert_eq!(store.records().unwrap().len(), kept);
    }
}

#[tokio::test]
async fn words_are_kept_only_after_the_notes_can_be_read() {
    let friends = Friends::new().await;
    let now = friends.start;
    let store = friends.alices_store();
    let good = serde_json::to_vec(&store.notes().unwrap()).unwrap();
    store.write_chat_object(NOTES_OBJECT, b"{}").unwrap();
    let sent = friends.write("m-1", "first", None, &[], now).await;
    assert_eq!(sent, Err(DirectApiError::Internal));
    assert!(store.records().unwrap().is_empty());
    let notes = store.read_chat_object(NOTES_OBJECT).unwrap().unwrap();
    assert_eq!(notes, b"{}");

    store.write_chat_object(NOTES_OBJECT, &good).unwrap();
    friends.write("m-1", "first", None, &[], now).await.unwrap();
    assert_eq!(store.records().unwrap().len(), 1);
    let shown = friends.alices_chat().details(None, now).unwrap();
    assert_eq!(shown.messages[0].state, MessageState::Waiting);
}

#[tokio::test]
async fn a_waiting_order_alone_cannot_move_to_another_chat() {
    let friends = Friends::new().await;
    let store = friends.alices_store();
    let now = friends.start;
    store
        .note_waiting(Waiting {
            request_id: "post".into(),
            conversation_id: "other".into(),
            written_at: now,
            needs_newer_home: false,
            behind: None,
        })
        .unwrap();
    assert_eq!(
        friends.write("post", "hello", None, &[], now).await,
        Err(DirectApiError::IntentConflict)
    );
    assert!(store.records().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delivery_waits_for_the_message_after_its_order_is_saved() {
    use std::time::{Duration, Instant};

    let friends = Friends::new().await;
    let store = friends.alices_store();
    let now = friends.start;
    let conversation = &friends.pair.conversation_id;
    let envelope = friends.envelope("post", true, now);
    friends.turn(true);
    store
        .mutate(|state| {
            store.note_waiting(Waiting {
                request_id: "post".into(),
                conversation_id: conversation.clone(),
                written_at: now,
                needs_newer_home: false,
                behind: None,
            })?;
            // mutate holds the lock. Wait until this pass takes its own
            // reference to it, while the message is still missing on disk.
            let lock = store.mutation_lock();
            let holders = Arc::strong_count(&lock);
            friends.alice.deliver_waiting(now);
            let deadline = Instant::now() + Duration::from_secs(10);
            while Arc::strong_count(&lock) == holders {
                assert!(friends.alice.is_delivering(conversation));
                assert!(Instant::now() < deadline, "delivery did not reach the lock");
                std::thread::sleep(Duration::from_millis(1));
            }
            state.messages.push(StoredMessage {
                envelope: encode(&envelope),
                incoming: false,
                recorded_at: now,
            });
            Ok(())
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while friends.alice.is_delivering(conversation) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(friends.bobs_summaries(now), ["post"]);
    assert!(store.notes().unwrap().waiting.is_empty());
}

#[tokio::test]
async fn a_stop_after_storing_a_newer_message_keeps_its_delivery_order() {
    use elastos_common::durable_file::stop_after;

    for steps in 0.. {
        assert!(steps < 20);
        let friends = Friends::new().await;
        let store = friends.alices_store();
        let now = friends.start;
        let intent = DirectMessageIntent {
            request_id: "post",
            conversation_id: &friends.pair.conversation_id,
            recipient_profile_did: &friends.pair.profile_b.document().profile_did,
            text: "post",
        };
        let content = DirectMessageContent {
            request_id: intent.request_id.into(),
            text: intent.text.into(),
            files: vec![friends.photo("trip.jpg", 900)],
            ..DirectMessageContent::default()
        };
        let done = stop_after(steps, || {
            store.claim_outgoing_intent(intent, false, now, |_| {
                prepare_direct_content(
                    &friends.pair.key_a,
                    &store.network,
                    &friends.pair.profile_a,
                    (
                        &friends.pair.conversation_id,
                        &friends.pair.profile_b.document().profile_did,
                    ),
                    &content,
                    now,
                )
            })
        });
        let stored = !store.records().unwrap().is_empty();
        friends.turn(true);
        friends.pass(now).await;
        assert_eq!(
            friends.bobs_summaries(now).len(),
            usize::from(stored),
            "step {steps}"
        );
        assert!(store.notes().unwrap().waiting.is_empty());
        if let Some(result) = done {
            result.unwrap();
            assert!(stored);
            break;
        }
    }
}

#[tokio::test]
async fn a_legacy_blank_message_is_expired_and_skipped_by_direct_retry_before_its_deadline() {
    let friends = Friends::new().await;
    let pair = &friends.pair;
    let envelope = tests::legacy_blank_message(pair, friends.start);
    let store = friends.alices_store();
    assert!(store
        .persist_message(&envelope, false, friends.start)
        .unwrap());
    friends.alice.inner.delivery_issues.lock().unwrap().insert(
        collaboration_message_envelope_sha256(&envelope),
        DirectDeliveryIssue::PeerUnreachable,
    );
    let now = friends.start + 1;
    let retry = friends
        .alice
        .retry_pending(&pair.profile_a.document().profile_did, now)
        .await;
    let messages = friends
        .alice
        .message_summaries(&pair.store_a, &pair.profile_a, &pair.conversation_id, now)
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].delivery_state, "expired");
    assert_eq!(messages[0].delivery_issue, None);
    assert_eq!(friends.calls(DIRECT_MESSAGE_PROVIDER_OP), 0);
    retry.unwrap();
}

fn preview(
    service: &CollaborationDirectMessageService,
    store: &crate::collaboration_contact_store::CollaborationContactStore,
    profile: &VerifiedCollaborationProfileDocument,
) -> DirectLastMessage {
    let mut list = service.conversation_summaries(store).unwrap();
    let messages = service.messages_of_the_list(store, profile).unwrap();
    CollaborationDirectMessageService::add_last_messages(&mut list, messages).unwrap();
    list.remove(0).last.unwrap()
}

#[tokio::test]
async fn both_chats_keep_the_answer_after_the_question_when_clocks_differ() {
    let friends = Friends::new().await;
    let alice = &friends.pair.profile_a.document().profile_did;
    let bob = &friends.pair.profile_b.document().profile_did;
    let chat = &friends.pair.conversation_id;
    // Bob is ten seconds behind. He writes a plain answer two seconds later.
    let asked = friends.start + 10;
    let answered = friends.start + 2;
    let question = friends
        .alice
        .persist_outgoing_for_test(alice, "q", chat, bob, "Ready?", asked)
        .unwrap();
    friends
        .bobs_store()
        .persist_message(&question, true, asked - 10)
        .unwrap();
    let answer = friends
        .bob
        .persist_outgoing_for_test(bob, "a", chat, alice, "Yes", answered)
        .unwrap();
    friends
        .alices_store()
        .persist_message(&answer, true, answered + 10)
        .unwrap();

    for home in [friends.alices_chat(), friends.bobs_chat()] {
        let shown = home.details(None, asked + 2).unwrap();
        let texts: Vec<_> = shown.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["Ready?", "Yes"]);
        assert_eq!(
            (shown.messages[0].at, shown.messages[1].at),
            (asked, answered)
        );
    }
    assert_eq!(friends.bobs_summaries(asked + 2), ["Ready?", "Yes"]);
    let pair = &friends.pair;
    for last in [
        preview(&friends.alice, &pair.store_a, &pair.profile_a),
        preview(&friends.bob, &pair.store_b, &pair.profile_b),
    ] {
        assert_eq!(last.text, "Yes");
        assert_eq!(last.created_at, answered);
    }
}

/// The clocks of both computers are put back by some seconds between two
/// messages, as computers do by themselves. New words stay below the ones before
/// in both chats, whoever wrote those and whether Bob's Home was on or off.
#[tokio::test]
async fn a_clock_that_is_put_back_puts_no_new_words_above_the_ones_before() {
    let friends = Friends::new().await;
    let start = friends.start + 40;
    let write = |id: &'static str, now| friends.write(id, id, None, &[], now);
    friends.turn(true);
    let arrived = Ok(DirectDeliveryStatus::ReceiptSettled);
    assert_eq!(write("one", start).await, arrived);
    assert_eq!(write("two", start - 2).await, arrived);
    // Bob answers by a clock that was put back too.
    let intent = DirectSendIntent {
        request_id: "three",
        conversation_id: &friends.pair.conversation_id,
        text: "three",
        retry_existing: false,
        now: start - 1,
    };
    let bobs = friends.context(&friends.bob, &friends.pair.profile_b);
    let extras = DirectExtras {
        reply_to: None,
        files: &[],
    };
    // It is brought by hand below. His Home's own way goes by the real clock, and
    // by that it would arrive once this test has run for ten seconds.
    friends.turn(false);
    let (his, off) = (&friends.pair.registry_b, friends.way.clone());
    his.set_carrier_invoker(off).await;
    let sent = friends.bob.send_with_context(&bobs, intent, extras).await;
    assert_eq!(sent, Ok(DirectDeliveryStatus::Pending));
    let state = friends.bobs_store().load().unwrap().unwrap();
    let answer = decode(&state.messages.last().unwrap().envelope, "answer").unwrap();
    let store = friends.alices_store();
    store.persist_message(&answer, true, start - 3).unwrap();
    let waits = Ok(DirectDeliveryStatus::Pending);
    assert_eq!(write("four", start - 4).await, waits);
    assert_eq!(write("five", start - 5).await, waits);
    assert_eq!(write("six", start + 1).await, waits);
    friends.turn(true);
    friends.pass(start + 2).await;

    let all = ["one", "two", "three", "four", "five", "six"];
    for home in [friends.alices_chat(), friends.bobs_chat()] {
        let shown = home.details(None, start + 3).unwrap();
        let texts: Vec<_> = shown.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, all);
    }
    assert_eq!(friends.bobs_summaries(start + 3), all);
    // No message is dated further ahead than another Home takes it.
    let far = start - 1 - MAX_COLLABORATION_CLOCK_SKEW_SECS;
    assert_eq!(write("seven", far).await, arrived);
    let state = friends.alices_store().load().unwrap().unwrap();
    let last = stored_message(state.messages.last().unwrap()).unwrap().1;
    assert_eq!(last.created_at, far);
    // And it still stands last here and there.
    for home in [friends.alices_chat(), friends.bobs_chat()] {
        let shown = home.details(None, start + 3).unwrap();
        assert_eq!(shown.messages.last().unwrap().text, "seven");
        assert_eq!(shown.messages.last().unwrap().at, far);
    }
}

/// The two files of a store, an older Home and days of waiting: after a clock was
/// put back the order stays, in both chats and each time it is read.
#[tokio::test]
async fn after_a_clock_was_put_back_the_order_stays_whatever_form_the_words_have() {
    let friends = Friends::new().await;
    let start = friends.start + 40;
    let texts = |chat: FriendChat| -> Vec<String> {
        let shown = chat.details(None, start + 9 * DAY).unwrap();
        shown.messages.into_iter().map(|m| m.text).collect()
    };
    friends.turn(true);
    friends.write("q", "q", None, &[], start).await.unwrap();
    let question = friends.alices_chat().details(None, start).unwrap().messages[0]
        .message_id
        .clone();
    // Bob's older Home gets the answer as plain words, signed anew.
    friends.way.older.store(true, Ordering::SeqCst);
    let answer = friends.write("a", "a", Some(&question), &[], start - 5);
    answer.await.unwrap();
    friends.pass(start - 4).await;
    assert_eq!(texts(friends.alices_chat()), ["q", "a"]);
    assert_eq!(friends.bobs_summaries(start), ["q", "a"]);
    // An answer and plain words lie in different files.
    friends.way.older.store(false, Ordering::SeqCst);
    let answer = friends.write("b", "b", Some(&question), &[], start - 6);
    answer.await.unwrap();
    friends.pass(start - 5).await;
    friends.write("c", "c", None, &[], start - 7).await.unwrap();
    friends.pass(start - 6).await;
    for chat in [friends.alices_chat(), friends.bobs_chat()] {
        assert_eq!(texts(chat), ["q", "a", "b", "c"]);
    }
    // These wait for days and are signed anew.
    friends.turn(false);
    for (id, now) in [("d", start + 50), ("e", start + 47), ("f", start + 45)] {
        friends.write(id, id, None, &[], now).await.unwrap();
    }
    friends.turn(true);
    friends.pass(start + 3 * DAY).await;
    for chat in [friends.alices_chat(), friends.bobs_chat()] {
        assert_eq!(texts(chat), ["q", "a", "b", "c", "d", "e", "f"]);
    }
}

/// A released Home tries again after 15 seconds, and what was written later can
/// arrive first. It still stands behind. And an answer that came last stands
/// last, however far behind the friend's clock is.
#[tokio::test]
async fn an_early_arrival_changes_no_order() {
    let friends = Friends::new().await;
    let start = friends.start + 40;
    let skew = MAX_COLLABORATION_CLOCK_SKEW_SECS;
    friends.write("one", "one", None, &[], start).await.unwrap();
    let two = friends.write("two", "two", None, &[], start + 1);
    two.await.unwrap();
    let sent = friends.alices_store().load().unwrap().unwrap().messages;
    for (entry, came) in std::iter::zip(sent.iter().rev(), [start + 1, start + 16]) {
        let envelope = decode(&entry.envelope, "message").unwrap();
        let bobs = friends.bobs_store();
        assert!(bobs.persist_message(&envelope, true, came).unwrap());
    }
    assert_eq!(friends.bobs_summaries(start + 17), ["one", "two"]);

    // Bob's clock is behind by nearly as much as two clocks may differ.
    let bob = &friends.pair.profile_b.document().profile_did;
    let alice = &friends.pair.profile_a.document().profile_did;
    let chat = &friends.pair.conversation_id;
    let answer = friends
        .bob
        .persist_outgoing_for_test(bob, "yes", chat, alice, "yes", start + 1 - skew)
        .unwrap();
    let store = friends.alices_store();
    store.persist_message(&answer, true, start).unwrap();
    let shown = friends.alices_chat().details(None, start + 2).unwrap();
    let texts: Vec<_> = shown.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["one", "two", "yes"]);
}

/// Bob's Home dates its words ahead, as far as Homes allow. They came before
/// Alice's answer, so they stand above it. And the same words under a second
/// envelope, which came at the same moment, are kept once.
#[tokio::test]
async fn words_dated_ahead_stand_where_they_came_and_a_double_is_kept_once() {
    let friends = Friends::new().await;
    let start = friends.start;
    let alice = &friends.pair.profile_a.document().profile_did;
    let ahead = start + MAX_COLLABORATION_CLOCK_SKEW_SECS;
    let content = DirectMessageContent {
        request_id: "ahead".into(),
        text: "ahead".into(),
        written_at: Some(ahead - 1),
        ..DirectMessageContent::default()
    };
    let signed = |at: u64| {
        prepare_direct_content(
            &friends.pair.key_b,
            &friends.pair.service_b.network_profile(),
            &friends.pair.profile_b,
            (&friends.pair.conversation_id, alice),
            &content,
            at,
        )
        .unwrap()
    };
    let store = friends.alices_store();
    assert!(store.persist_message(&signed(ahead), true, start).unwrap());
    let again = signed(ahead - 1);
    assert!(!store.persist_message(&again, true, start).unwrap());
    let answer = friends.write("answer", "answer", None, &[], start + 1);
    answer.await.unwrap();
    let shown = friends.alices_chat().details(None, start + 2).unwrap();
    let texts: Vec<_> = shown.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["ahead", "answer"]);
}

/// Two messages waited for Bob's Home. The first came 30 seconds after it was
/// written, which still counts as prompt, and the second 31 seconds after.
#[tokio::test]
async fn a_message_that_waited_a_second_longer_does_not_stand_above_the_one_before() {
    let friends = Friends::new().await;
    let alice = &friends.pair.profile_a.document().profile_did;
    let bob = &friends.pair.profile_b.document().profile_did;
    let chat = &friends.pair.conversation_id;
    let (start, skew) = (friends.start, MAX_COLLABORATION_CLOCK_SKEW_SECS);
    let arrive = |id: &str, text: &str, written: u64, came: u64| {
        let envelope = friends
            .alice
            .persist_outgoing_for_test(alice, id, chat, bob, text, written)
            .unwrap();
        friends
            .bobs_store()
            .persist_message(&envelope, true, came)
            .unwrap();
    };
    arrive("m-1", "the first", start, start + skew);
    arrive("m-2", "the second", start + 1, start + 1 + skew + 1);
    // One that Alice wrote before both, and that took its time.
    arrive("m-0", "before them", start - 5, start + skew + 40);
    // The third was read at once, and the next one came late again.
    arrive("m-3", "the third", start + 80, start + 81);
    arrive("m-4", "the fourth", start + 80, start + 80 + skew + 9);
    let now = start + 80 + skew + 20;
    let wanted = [
        "before them",
        "the first",
        "the second",
        "the third",
        "the fourth",
    ];
    assert_eq!(friends.bobs_summaries(now), wanted);
    let shown = friends.bobs_chat().details(None, now).unwrap();
    let texts: Vec<_> = shown.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, wanted);
    let pair = &friends.pair;
    let last = preview(&friends.bob, &pair.store_b, &pair.profile_b);
    assert_eq!(last.text, "the fourth");
}

/// What waited comes in any order. The first counts as prompt only when it comes
/// first, and the others always do. They stand as Alice wrote them, whichever
/// came first.
#[tokio::test]
async fn messages_that_waited_stand_as_they_were_written_in_whatever_order_they_come() {
    let texts = ["one", "two", "three", "four", "five"];
    let mut orders = vec![vec![]];
    for place in 0..texts.len() {
        orders = orders
            .into_iter()
            .flat_map(|order: Vec<usize>| {
                (0..=order.len()).map(move |at| {
                    let mut order = order.clone();
                    order.insert(at, place);
                    order
                })
            })
            .collect();
    }
    assert_eq!(orders.len(), 120);
    let friends = Friends::new().await;
    let alice = &friends.pair.profile_a.document().profile_did;
    let bob = &friends.pair.profile_b.document().profile_did;
    let chat = &friends.pair.conversation_id;
    let (start, skew) = (friends.start, MAX_COLLABORATION_CLOCK_SKEW_SECS);
    let written = [start, start + 2, start + 9, start + 10, start + 14];
    let envelopes: Vec<SignedCollaborationMessage> = std::iter::zip(texts, written)
        .map(|(text, written)| {
            let made = friends
                .alice
                .persist_outgoing_for_test(alice, text, chat, bob, text, written);
            serde_json::from_slice(&made.unwrap()).unwrap()
        })
        .collect();
    for order in orders {
        let came = |at: usize| match at {
            // Of the first two one comes at the limit, and one behind it.
            0 => start + skew - 3,
            at => start + skew + at as u64,
        };
        let messages: Vec<_> = std::iter::zip(0.., &order)
            .map(|(at, message)| (texts[*message], &envelopes[*message], came(at)))
            .collect();
        for saved in [Saved::ByTheClock, Saved::InOrder] {
            let places = Friends::bobs_places(&messages, saved);
            assert_eq!(places, texts, "came as {order:?}, {:?}", saved(0));
        }
    }
}

/// Alice's Home sends what waits in the order in which she wrote it, also when
/// it had come to a later one before Bob's Home was there.
#[tokio::test]
async fn what_waits_goes_out_in_the_order_of_writing_wherever_the_last_try_ended() {
    for waits in [true, false] {
        let friends = Friends::new().await;
        let alice = &friends.pair.profile_a.document().profile_did;
        for (index, text) in ["one", "two", "three"].into_iter().enumerate() {
            let at = friends.start + index as u64;
            if waits {
                friends.write(text, text, None, &[], at).await.unwrap();
            } else {
                // From a Home that did not yet note what waits.
                let envelope = friends.envelope(text, false, at);
                let store = friends.alices_store();
                store.persist_message(&envelope, false, at).unwrap();
            }
        }
        let offsets = &friends.alice.inner.retry_offsets;
        offsets.lock().unwrap().insert(alice.clone(), 1);
        friends.turn(true);
        // After many failures the next try would be far.
        let next = || {
            let schedule = friends.alice.inner.waiting.lock().unwrap();
            let turn = schedule.conversations.get(&friends.pair.conversation_id);
            turn.and_then(|turn| turn.next)
        };
        let minute = std::time::Duration::from_secs(60);
        if waits {
            let mut schedule = friends.alice.inner.waiting.lock().unwrap();
            let chat = friends.pair.conversation_id.clone();
            let far = std::time::Instant::now() + 5 * minute;
            schedule.conversations.entry(chat).or_default().next = Some(far);
        }
        let tried = friends.alice.retry_pending(alice, friends.start + 4).await;
        tried.unwrap();
        if waits {
            assert!(next().unwrap() <= std::time::Instant::now() + minute);
            assert!(friends.bobs_store().records().unwrap().is_empty());
            friends.pass(friends.start + 4).await;
        }
        let came: Vec<_> = friends.bobs_store().records().unwrap();
        let texts: Vec<_> = came
            .iter()
            .map(|record| {
                let envelope: SignedCollaborationMessage =
                    serde_json::from_slice(&record.envelope_bytes).unwrap();
                DirectMessageContent::of(&envelope.payload).unwrap().text
            })
            .collect();
        assert_eq!(texts, ["one", "two", "three"], "waits: {waits}");
    }
}

#[tokio::test]
async fn messages_arrive_in_the_order_in_which_they_were_written() {
    let friends = Friends::new().await;
    let start = friends.start;
    for (index, text) in ["one", "two", "three"].into_iter().enumerate() {
        let id = format!("m-{index}");
        let at = start + index as u64;
        friends.write(&id, text, None, &[], at).await.unwrap();
    }
    friends.turn(true);
    // Written when Bob is back, before the others went: it does not overtake.
    let later = start + 3 * DAY;
    friends
        .write("m-3", "four", None, &[], later)
        .await
        .unwrap();
    friends.pass(later).await;
    let bobs = friends.bobs_chat().details(None, later).unwrap();
    let texts: Vec<_> = bobs.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["one", "two", "three", "four"]);
    assert!(friends.alices_store().notes().unwrap().waiting.is_empty());
}

#[tokio::test]
async fn an_older_home_gets_the_words_and_a_photo_waits_until_it_is_newer() {
    check_photo_after_update(60).await;
    check_photo_after_update(10).await;
}

async fn check_photo_after_update(delay: u64) {
    let friends = Friends::new().await;
    let start = friends.start;
    friends
        .write("m-1", "the first", None, &[], start)
        .await
        .unwrap();
    let first = friends.alices_chat().details(None, start).unwrap().messages[0]
        .message_id
        .clone();
    let photo = friends.photo("beach.jpg", 9_000);
    friends
        .write("m-2", "", None, std::slice::from_ref(&photo.id), start + 1)
        .await
        .unwrap();
    friends
        .write("m-3", "an answer", Some(&first), &[], start + 2)
        .await
        .unwrap();
    friends.way.older.store(true, Ordering::SeqCst);
    friends.turn(true);
    let later = start + 2 * DAY;
    friends.pass(later).await;
    let bobs = friends.bobs_chat().details(None, later).unwrap();
    let texts: Vec<_> = bobs.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["the first", "an answer"]);
    assert!(bobs
        .messages
        .iter()
        .all(|m| m.written_at.is_none() && m.answers.is_none()));
    let alices = friends.alices_chat().details(None, later).unwrap();
    let states: Vec<_> = alices
        .messages
        .iter()
        .map(|m| (m.state, m.waits_for))
        .collect();
    assert_eq!(
        states,
        [
            (MessageState::Arrived, None),
            (MessageState::Waiting, Some(WaitsFor::NewerHome)),
            (MessageState::Arrived, None),
        ]
    );
    // Bob's Home shows plain words. Alice still sees what she answered.
    let answers = alices.messages[2].answers.clone().unwrap();
    assert_eq!(
        (answers.own, answers.text.as_deref()),
        (true, Some("the first"))
    );
    // Bob updates.
    friends.way.older.store(false, Ordering::SeqCst);
    let updated = later + delay;
    friends.pass(updated).await;
    let bobs = friends.bobs_chat().details(None, updated).unwrap();
    assert_eq!(bobs.messages.len(), 3);
    let shown = bobs.messages.iter().find(|m| !m.files.is_empty()).unwrap();
    assert!(shown.files[0].photo);
    assert_eq!(shown.written_at, Some(start + 1));
    assert_eq!(shown.arrived_at, Some(updated));
    // The words went under a later time. The photo stands between them all the same.
    let texts: Vec<_> = bobs.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["the first", "", "an answer"]);
    assert_eq!(
        friends.bobs_summaries(updated),
        ["the first", "Photo", "an answer"]
    );
    let pair = &friends.pair;
    assert_eq!(
        preview(&friends.bob, &pair.store_b, &pair.profile_b).text,
        "an answer"
    );
    let alices = friends.alices_chat().details(None, updated).unwrap();
    assert!(alices
        .messages
        .iter()
        .all(|m| m.state == MessageState::Arrived));
}

/// Both Homes are on, and Bob's is an older one. Alice's Home keeps the reason
/// from the moment it learns it, also when it starts again. Days later the
/// photo stands where she wrote it.
#[tokio::test]
async fn a_photo_held_for_days_names_its_reason_and_stands_where_it_came() {
    let friends = Friends::new().await;
    let start = friends.start;
    let photo = friends.photo("beach.jpg", 9_000);
    let files = std::slice::from_ref(&photo.id);
    let waits_for = |now| friends.alices_chat().details(None, now).unwrap().messages[0].waits_for;
    friends.write("m-1", "", None, files, start).await.unwrap();
    friends.pass(start).await;
    assert_eq!(waits_for(start), Some(WaitsFor::FriendsHome));
    friends
        .write("m-2", "do you like it?", None, &[], start + 1)
        .await
        .unwrap();
    friends.pass(start + 1).await;

    // Bob's Home answers about the photo, and then the way breaks off.
    friends.way.older.store(true, Ordering::SeqCst);
    friends.way.calls_left.store(1, Ordering::SeqCst);
    friends.turn(true);
    friends.pass(start + 2).await;
    assert_eq!(waits_for(start + 2), Some(WaitsFor::NewerHome));
    // What a start of Alice's Home forgets.
    *friends.alice.inner.waiting.lock().unwrap() = Default::default();
    assert_eq!(waits_for(start + 2), Some(WaitsFor::NewerHome));
    friends.way.calls_left.store(u64::MAX, Ordering::SeqCst);
    friends.pass(start + 3).await;
    assert_eq!(friends.bobs_summaries(start + 3), ["do you like it?"]);

    // Meanwhile Bob writes more than Chat shows at once.
    let bob = friends.pair.profile_b.document().profile_did.clone();
    let alice = friends.pair.profile_a.document().profile_did.clone();
    let lines = MAX_DIRECT_MESSAGE_READ_RECORDS;
    for index in 0..lines {
        let id = format!("bob-{index}");
        let at = start + 60 + index as u64;
        friends
            .bob
            .persist_outgoing_for_test(&bob, &id, &friends.pair.conversation_id, &alice, &id, at)
            .unwrap();
    }
    // Bob updates. The way breaks off within the photo: that is no reason to
    // name his Home's update any more.
    let later = start + 5 * DAY;
    friends.way.older.store(false, Ordering::SeqCst);
    friends.way.calls_left.store(1, Ordering::SeqCst);
    friends.pass(later).await;
    assert_eq!(waits_for(later), Some(WaitsFor::FriendsHome));
    friends.way.calls_left.store(u64::MAX, Ordering::SeqCst);
    friends.pass(later + 60).await;
    let bobs = friends.bobs_chat().details(None, later + 60).unwrap();
    assert_eq!(bobs.messages.len(), lines);
    // Bob saw all the others before it, so it is the last. Its time is told.
    let last = bobs.messages.last().unwrap();
    assert_eq!((last.files.len(), last.at), (1, start));
    assert_eq!(last.arrived_at, Some(later + 60));
    let summaries = friends.bobs_summaries(later + 60);
    assert_eq!(summaries.len(), lines);
    assert_eq!(summaries[0], "bob-1");
    assert_eq!(summaries[lines - 1], "Photo");
}

/// Alice deletes the words for herself. Bob keeps them, so the photo that she
/// wrote after them stands behind them, whether or not his receipt came back.
#[tokio::test]
async fn a_photo_stays_behind_words_that_the_writer_deleted() {
    // Both cases first, so that a failure shows both.
    let mut shown = Vec::new();
    for lose_receipts in [false, true] {
        let friends = Friends::new().await;
        let start = friends.start;
        friends
            .write("m-1", "hello", None, &[], start)
            .await
            .unwrap();
        let photo = friends.photo("beach.jpg", 9_000);
        let files = std::slice::from_ref(&photo.id);
        friends
            .write("m-2", "", None, files, start + 1)
            .await
            .unwrap();
        let way = &friends.way;
        way.older.store(true, Ordering::SeqCst);
        way.lose_receipts.store(lose_receipts, Ordering::SeqCst);
        friends.turn(true);
        let later = start + 2 * DAY;
        friends.pass(later).await;
        assert_eq!(friends.bobs_summaries(later), ["hello"]);
        let alices = friends.alices_chat();
        let id = alices.details(None, later).unwrap().messages[0]
            .message_id
            .clone();
        alices.delete(&id).unwrap();

        way.older.store(false, Ordering::SeqCst);
        way.lose_receipts.store(false, Ordering::SeqCst);
        friends.pass(later + 60).await;
        shown.push(friends.bobs_summaries(later + 60));
        let pair = &friends.pair;
        assert_eq!(
            preview(&friends.bob, &pair.store_b, &pair.profile_b).text,
            "Photo"
        );
        let bobs = friends.bobs_chat().details(None, later + 60).unwrap();
        let photo = bobs.messages.iter().find(|m| !m.files.is_empty()).unwrap();
        assert_eq!(photo.written_at, Some(start + 1));
        assert_eq!(alices.details(None, later + 60).unwrap().messages.len(), 1);
    }
    assert_eq!(shown, [["hello", "Photo"], ["hello", "Photo"]]);
}

/// Alice's own message keeps its time, also when it goes again in the plain form.
#[tokio::test]
async fn an_answer_to_an_older_home_keeps_its_place_among_those_of_its_second() {
    let friends = Friends::new().await;
    let start = friends.start;
    let first = friends.write("m-1", "one", None, &[], start);
    first.await.unwrap();
    let id = friends.alices_chat().details(None, start).unwrap().messages[0]
        .message_id
        .clone();
    for (request, reply_to) in [("m-2", Some(id.as_str())), ("m-3", None), ("m-4", None)] {
        friends
            .write(request, request, reply_to, &[], start + 1)
            .await
            .unwrap();
    }
    friends.way.older.store(true, Ordering::SeqCst);
    friends.turn(true);
    friends.pass(start + 2).await;
    let alices = friends.alices_chat().details(None, start + 2).unwrap();
    let times: Vec<_> = alices.messages.iter().map(|m| m.at).collect();
    assert_eq!(times, [start, start + 1, start + 1, start + 1]);
    assert_eq!(
        friends.bobs_summaries(start + 2),
        ["one", "m-2", "m-3", "m-4"]
    );
}

/// The ticks of a photo stand for its bytes: the message goes after them, and a
/// transfer that broke off goes on with the next part.
#[tokio::test]
async fn a_photo_arrives_whole_before_its_ticks_and_goes_on_where_it_stopped() {
    let friends = Friends::new().await;
    let start = friends.start;
    let length = 3 * PART_BYTES + 17;
    let photo = friends.photo("beach.jpg", length);
    assert_eq!(
        (photo.size, photo.media_type.as_str()),
        (length as u64, "image/jpeg")
    );
    friends
        .write(
            "m-1",
            "Found us a spot",
            None,
            std::slice::from_ref(&photo.id),
            start,
        )
        .await
        .unwrap();
    friends.pass(start).await;
    friends.turn(true);
    // One question what Bob's Home takes, one what it has, and two parts.
    friends.way.calls_left.store(4, Ordering::SeqCst);
    friends.pass(start + 1).await;
    assert!(friends
        .bobs_chat()
        .details(None, start)
        .unwrap()
        .messages
        .is_empty());
    let alices = friends.alices_chat().details(None, start + 1).unwrap();
    assert_eq!(alices.messages[0].state, MessageState::Waiting);

    let before = friends.calls(FILE_PART_OP);
    friends.way.calls_left.store(u64::MAX, Ordering::SeqCst);
    friends.pass(start + 2).await;
    assert_eq!(
        friends.calls(FILE_PART_OP) - before,
        3,
        "the question and the two parts that were missing"
    );
    let bobs = friends.bobs_chat();
    let message = bobs.details(None, start + 2).unwrap().messages[0].clone();
    assert_eq!(message.text, "Found us a spot");
    let open = bobs.open_file(&message.message_id, &photo.id).unwrap();
    assert_eq!(open.media_type, "image/jpeg");
    let bytes: Vec<u8> = (0..open.parts())
        .flat_map(|n| open.read(n).unwrap())
        .collect();
    assert_eq!(bytes.len(), length);
    use sha2::Digest as _;
    assert_eq!(hex::encode(sha2::Sha256::digest(&bytes)), photo.sha256);
    // On the disk it is locked like every other file of the person.
    let conversation = &friends.pair.conversation_id;
    let folder = friends
        .bobs_store()
        .files_folder_for_test(conversation, Whose::Friends);
    let stored = std::fs::read(folder.join(&photo.id).join("part-00001")).unwrap();
    let plain = &bytes[PART_BYTES..PART_BYTES + 64];
    assert!(!stored.windows(plain.len()).any(|window| window == plain));
}

#[tokio::test]
async fn a_message_is_refused_while_its_file_is_not_here_or_is_another_one() {
    let friends = Friends::new().await;
    friends.turn(true);
    let start = friends.start;
    let photo = friends.photo("beach.jpg", PART_BYTES + 5);
    let content = DirectMessageContent {
        request_id: "m-1".into(),
        files: vec![photo.clone()],
        ..Default::default()
    };
    let bob = friends.pair.profile_b.document().profile_did.clone();
    let alice = friends.pair.profile_a.document().profile_did.clone();
    let envelope = prepare_direct_content(
        &friends.pair.key_a,
        &friends.pair.service_a.network_profile(),
        &friends.pair.profile_a,
        (&friends.pair.conversation_id, &bob),
        &content,
        start,
    )
    .unwrap();
    let device = friends.way.alice_device.clone();
    let refusal = friends.bob.receive(&envelope, &device, start).unwrap_err();
    assert!(refusal.to_string().contains("not here yet"), "{refusal}");

    let part = |index: Option<u32>, bytes: &[u8], from: &str| {
        serde_json::to_value(FilePart {
            op: FILE_PART_OP.to_string(),
            to: bob.clone(),
            from: from.to_string(),
            message: "m-1".to_string(),
            file: photo.clone(),
            index,
            bytes: encode(bytes),
        })
        .unwrap()
    };
    let right = |index| {
        friends
            .alices_store()
            .read_part(&friends.pair.conversation_id, Whose::Own, &photo, index)
            .unwrap()
    };
    let refused = serde_json::json!({"status": "error"});
    for (request, from_device, why) in [
        (
            part(Some(0), &right(0), &alice),
            "did:key:zOther",
            "another Home",
        ),
        (
            part(Some(0), &right(0), &bob),
            device.as_str(),
            "no contact",
        ),
        (
            part(Some(0), &right(0)[1..], &alice),
            device.as_str(),
            "a short part",
        ),
        (
            part(Some(2), &right(1), &alice),
            device.as_str(),
            "a part too many",
        ),
        (
            part(None, &right(1), &alice),
            device.as_str(),
            "a part without a number",
        ),
    ] {
        let answer = friends.bob.answer_friends_home(request, from_device).await;
        assert_eq!(answer, refused, "{why}");
    }
    let answer = |index, bytes: Vec<u8>| {
        let request = part(Some(index), &bytes, &alice);
        let (bob, device) = (friends.bob.clone(), device.clone());
        async move { bob.answer_friends_home(request, &device).await["next"].clone() }
    };
    assert_eq!(answer(0, right(0)).await, 1);
    // The last part is another one, so the hash is wrong: all of it again.
    assert_eq!(answer(1, vec![7; 5]).await, 0);
    assert!(friends.bob.receive(&envelope, &device, start).is_err());
    assert_eq!(answer(1, right(1)).await, 0);
    assert_eq!(answer(0, right(0)).await, 2);
    friends.bob.receive(&envelope, &device, start).unwrap();
    // Nobody but a contact learns what this Home takes.
    let question = serde_json::json!({"op": ABLE_OP, "to": bob, "from": alice});
    let stranger = friends
        .bob
        .answer_friends_home(question.clone(), "did:key:zOther");
    assert_eq!(stranger.await, refused);
    let answer = friends.bob.answer_friends_home(question, &device).await;
    assert_eq!(
        answer["takes"],
        serde_json::json!(["written_at", "place", "reply_to", "files"])
    );
}

#[tokio::test]
async fn a_file_that_is_not_sent_or_too_large_leaves_nothing() {
    let friends = Friends::new().await;
    let chat = friends.alices_chat();
    let folder = friends
        .alices_store()
        .files_folder_for_test(&friends.pair.conversation_id, Whose::Own);
    let kept = || std::fs::read_dir(&folder).map_or(0, |files| files.count());
    let mut half = chat.begin_file("a.bin", friends.start).unwrap();
    half.push(&vec![1; PART_BYTES + 1]).unwrap();
    assert_eq!(kept(), 1);
    drop(half);
    assert_eq!(kept(), 0);
    assert!(chat
        .begin_file("a.bin", friends.start)
        .unwrap()
        .finish()
        .is_err());
    let mut large = chat.begin_file("a.bin", friends.start).unwrap();
    let mebibyte = vec![0; 1024 * 1024];
    let pushed = (0..200)
        .map(|_| large.push(&mebibyte))
        .filter(|r| r.is_ok())
        .count();
    assert_eq!(pushed as u64, MAX_FILE_BYTES / (1024 * 1024));
    drop(large);
    assert_eq!(kept(), 0);

    // Chosen and never sent: the next file after a day clears it away. One that
    // a message names stays.
    let unsent = friends.photo("unsent.jpg", 100);
    let sent = friends.photo("sent.jpg", 100);
    friends
        .write(
            "m-1",
            "",
            None,
            std::slice::from_ref(&sent.id),
            friends.start,
        )
        .await
        .unwrap();
    chat.begin_file("b.bin", now_ts() + 2 * DAY).unwrap();
    assert!(!folder.join(&unsent.id).exists());
    assert!(folder.join(&sent.id).exists());
}

/// Deleting is for this Home alone. A late second envelope does not bring a
/// message back, and one that waits is not delivered.
#[tokio::test]
async fn a_deleted_message_stays_deleted_here_and_stays_with_the_friend() {
    let friends = Friends::new().await;
    friends.turn(true);
    let start = friends.start;
    let photo = friends.photo("beach.jpg", 5_000);
    friends.way.lose_receipts.store(true, Ordering::SeqCst);
    friends
        .write("m-1", "look", None, std::slice::from_ref(&photo.id), start)
        .await
        .unwrap();
    friends.pass(start).await;
    let bobs = friends.bobs_chat();
    let id = bobs.details(None, start).unwrap().messages[0]
        .message_id
        .clone();
    let folder = friends
        .bobs_store()
        .files_folder_for_test(&friends.pair.conversation_id, Whose::Friends);
    assert!(folder.join(&photo.id).exists());
    bobs.delete(&id).unwrap();
    assert!(!folder.join(&photo.id).exists());
    assert_eq!(bobs.delete(&id), Err(DirectApiError::InvalidRequest));
    let empty = bobs.details(None, start).unwrap();
    assert!(empty.messages.is_empty() && empty.unread == 0);

    friends.way.lose_receipts.store(false, Ordering::SeqCst);
    friends.pass(start + 2 * DAY).await;
    assert!(bobs
        .details(None, start + 2 * DAY)
        .unwrap()
        .messages
        .is_empty());
    assert!(!folder.join(&photo.id).exists(), "its photo stays away too");
    let alices = friends.alices_chat();
    let kept = alices.details(None, start + 2 * DAY).unwrap();
    assert_eq!(kept.messages[0].state, MessageState::Arrived);

    friends.turn(false);
    let later = start + 2 * DAY;
    friends
        .write("m-2", "never mind", None, &[], later)
        .await
        .unwrap();
    let id = alices.details(None, later).unwrap().messages[1]
        .message_id
        .clone();
    alices.delete(&id).unwrap();
    friends.turn(true);
    friends.pass(later + 60).await;
    assert!(bobs.details(None, later + 60).unwrap().messages.is_empty());
    assert_eq!(alices.details(None, later + 60).unwrap().messages.len(), 1);
}

/// A friend's Home signs a message anew, and it stays deleted. Other words under
/// its name are another message: it is kept, new, and stays when the first one goes.
#[tokio::test]
async fn other_words_under_a_deleted_name_are_a_message_of_their_own() {
    let friends = Friends::new().await;
    let start = friends.start;
    let signed = |text: &str, at: u64| {
        let content = DirectMessageContent {
            request_id: "m-1".into(),
            text: text.into(),
            ..DirectMessageContent::default()
        };
        let bob = &friends.pair.profile_b.document().profile_did;
        let network = friends.pair.service_a.network_profile();
        let (key, profile) = (&friends.pair.key_a, &friends.pair.profile_a);
        let chat = (friends.pair.conversation_id.as_str(), bob.as_str());
        prepare_direct_content(key, &network, profile, chat, &content, at).unwrap()
    };
    let (store, bobs) = (friends.bobs_store(), friends.bobs_chat());
    let comes = |envelope: &[u8], at: u64| {
        let device = &friends.way.alice_device;
        friends.bob.receive(envelope, device, at).unwrap();
    };
    let shown = |at: u64| {
        let chat = bobs.details(None, at).unwrap();
        let texts = chat.messages.iter().map(|it| it.text.clone());
        (texts.collect::<Vec<_>>(), chat.unread)
    };
    let named = |text: &str, at: u64| {
        let all = bobs.details(None, at).unwrap().messages;
        let found = all.into_iter().find(|it| it.text == text);
        found.unwrap().message_id
    };
    comes(&signed("first", start), start);
    bobs.delete(&named("first", start)).unwrap();
    comes(&signed("first", start + 1), start + 1);
    assert_eq!(shown(start + 1), (vec![], 0));

    for at in [start + 2, start + 3] {
        comes(&signed("other", at), at);
        assert_eq!(shown(at), (vec!["other".to_string()], 1));
    }
    // Two that are both here: the one that goes takes nothing of the other.
    comes(&signed("third", start + 4), start + 4);
    bobs.delete(&named("other", start + 4)).unwrap();
    assert_eq!(shown(start + 4), (vec!["third".to_string()], 1));
    for text in ["first", "other"] {
        comes(&signed(text, start + 5), start + 5);
    }
    assert_eq!(shown(start + 5), (vec!["third".to_string()], 1));

    // Home stopped before the receipt of the one that is not the first of its name.
    // The person has read the others, and this one is new.
    let halfway = signed("fourth", start + 6);
    bobs.mark_read().unwrap();
    assert!(store.persist_message(&halfway, true, start + 6).unwrap());
    assert_eq!(shown(start + 6).1, 0);
    comes(&halfway, start + 7);
    assert_ne!(shown(start + 7).1, 0);
    // It comes once more after that, and is not new again.
    bobs.mark_read().unwrap();
    comes(&signed("fourth", start + 7), start + 7);
    assert_eq!(shown(start + 7).1, 0);
    let hash = collaboration_message_envelope_sha256(&halfway);
    assert!(store.receipt(&hash).unwrap().is_some());

    // A note of an earlier version does not say which words it means.
    bobs.delete(&named("third", start + 7)).unwrap();
    bobs.delete(&named("fourth", start + 7)).unwrap();
    let forget = |notes: &mut super::notes::Notes| {
        notes.deleted.iter_mut().for_each(|note| note.said.clear());
    };
    store.note(forget).unwrap();
    comes(&signed("third", start + 8), start + 8);
    assert_eq!(shown(start + 8), (vec![], 0));
}

/// An answer shows the words that it answers, and no others that came under their
/// name: not while both are here, and not when the first ones are deleted.
#[tokio::test]
async fn an_answer_shows_no_other_words_of_the_same_name() {
    let friends = Friends::new().await;
    let start = friends.start;
    let bobs = friends.bobs_chat();
    let comes = |name: &str, text: &str, answers: Option<&str>, at: u64| {
        let reply_to = answers.map(|name| super::content::DirectReply {
            request_id: name.into(),
            own: true,
        });
        let content = DirectMessageContent {
            request_id: name.into(),
            text: text.into(),
            reply_to,
            ..DirectMessageContent::default()
        };
        let bob = &friends.pair.profile_b.document().profile_did;
        let network = friends.pair.service_a.network_profile();
        let (key, profile) = (&friends.pair.key_a, &friends.pair.profile_a);
        let chat = (friends.pair.conversation_id.as_str(), bob.as_str());
        let envelope = prepare_direct_content(key, &network, profile, chat, &content, at);
        let device = &friends.way.alice_device;
        friends.bob.receive(&envelope.unwrap(), device, at).unwrap();
    };
    let shown = |at: u64| {
        let all = bobs.details(None, at).unwrap().messages;
        let answer = all.into_iter().find(|it| it.text == "yes").unwrap();
        let answers = answer.answers.unwrap();
        assert_eq!(answers.text.is_some(), answers.message_id.is_some());
        answers.text
    };
    comes("q", "Saturday at three?", None, start);
    comes("a", "yes", Some("q"), start + 1);
    assert_eq!(shown(start + 1).as_deref(), Some("Saturday at three?"));
    let first = bobs.details(None, start + 1).unwrap().messages[0]
        .message_id
        .clone();
    comes("q", "Lend me everything?", None, start + 2);
    assert_eq!(shown(start + 2), None, "two of one name");
    bobs.delete(&first).unwrap();
    assert_eq!(bobs.details(None, start + 2).unwrap().messages.len(), 2);
    assert_eq!(shown(start + 2), None, "the other one was not answered");
}

/// Two messages of a friend under one name. The unread mark goes with the last of
/// them, also when Home stopped in the middle of the first deletion. And nothing is
/// decided while the store is in other hands: a message may just be coming in.
#[tokio::test]
async fn an_unread_mark_goes_with_the_last_message_of_its_name() {
    use elastos_common::durable_file::stop_after;

    let friends = Friends::new().await;
    let start = friends.start;
    let (store, bobs) = (friends.bobs_store(), friends.bobs_chat());
    for (text, at) in [("first", start), ("other", start + 1)] {
        let content = DirectMessageContent {
            request_id: "m-1".into(),
            text: text.into(),
            ..DirectMessageContent::default()
        };
        let bob = &friends.pair.profile_b.document().profile_did;
        let network = friends.pair.service_a.network_profile();
        let (key, profile) = (&friends.pair.key_a, &friends.pair.profile_a);
        let chat = (friends.pair.conversation_id.as_str(), bob.as_str());
        let envelope = prepare_direct_content(key, &network, profile, chat, &content, at);
        let device = &friends.way.alice_device;
        friends.bob.receive(&envelope.unwrap(), device, at).unwrap();
    }
    let now = start + 1;
    let both = bobs.details(None, now).unwrap().messages;
    let [first, other] = [0, 1].map(|at| both[at].message_id.clone());
    assert!(stop_after(4, || bobs.delete(&first)).is_none());
    assert_eq!(
        store.records().unwrap().len(),
        2,
        "it stopped after the note"
    );
    let left = bobs.details(None, now).unwrap();
    assert_eq!((left.messages.len(), left.unread), (1, 1));
    // The list of chats counts the marks, whatever messages are here.
    let marks = || {
        let notes = store.notes().unwrap();
        notes.unread_count(&friends.pair.conversation_id)
    };
    assert_eq!(marks(), 1);

    let lock = store.mutation_lock();
    let held = lock.lock().unwrap();
    std::thread::scope(|threads| {
        let deletes = threads.spawn(|| bobs.delete(&other));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let early = store.notes().unwrap().deleted.len();
        drop(held);
        deletes.join().unwrap().unwrap();
        assert_eq!(early, 1, "the note waits for the store");
    });
    let empty = bobs.details(None, now).unwrap();
    assert_eq!((empty.messages.len(), empty.unread), (0, 0));
    assert_eq!(marks(), 0, "the list of chats");
    assert!(store.records().unwrap().is_empty());
}

#[tokio::test]
async fn removing_the_contact_ends_the_waiting() {
    let friends = Friends::new().await;
    let start = friends.start;
    friends
        .write("m-1", "hello?", None, &[], start)
        .await
        .unwrap();
    friends
        .pair
        .service_a
        .remove_contact(
            &friends.pair.store_a,
            &friends.pair.profile_a,
            &friends.pair.profile_b.document().profile_did,
            start,
        )
        .await
        .unwrap();
    friends.turn(true);
    let calls = friends.calls(DIRECT_MESSAGE_PROVIDER_OP);
    friends.pass(start + 1).await;
    assert_eq!(friends.calls(DIRECT_MESSAGE_PROVIDER_OP), calls);
    assert!(friends.alices_store().notes().unwrap().waiting.is_empty());
    // It stays here to be read, and claims nothing.
    let shown = friends.alices_chat().details(None, start + 1).unwrap();
    assert_eq!(shown.messages[0].state, MessageState::Ended);
}

/// A block sends nothing and deletes nothing: what waits goes on when it ends. A
/// contact that is removed behind it stays removed.
#[tokio::test]
async fn a_block_keeps_what_waits_and_a_removal_behind_it_counts() {
    let friends = Friends::new().await;
    let start = friends.start;
    let (mine, bob) = (
        &friends.pair.store_a,
        friends.pair.profile_b.document().profile_did.clone(),
    );
    friends
        .write("m-1", "hello?", None, &[], start)
        .await
        .unwrap();
    mine.block_person(&bob, "Bob", None, start).unwrap();
    friends.turn(true);
    let calls = friends.calls(DIRECT_MESSAGE_PROVIDER_OP);
    friends.pass(start + 60).await;
    assert_eq!(friends.calls(DIRECT_MESSAGE_PROVIDER_OP), calls);
    assert_eq!(friends.alices_store().notes().unwrap().waiting.len(), 1);
    mine.unblock_person(&bob).unwrap();
    friends.pass(start + 120).await;
    let got = friends.bobs_chat().details(None, start + 120).unwrap();
    assert_eq!(got.messages.len(), 1);

    mine.block_person(&bob, "Bob", None, start + 130).unwrap();
    friends
        .pair
        .service_a
        .remove_contact(mine, &friends.pair.profile_a, &bob, start + 140)
        .await
        .unwrap();
    mine.unblock_person(&bob).unwrap();
    let now = mine.snapshot().unwrap();
    assert!(now.contacts().is_empty() && now.removed().len() == 1);
}

/// What a block holds back is not called ended: it goes out when the block ends.
/// Only a removal ends it.
#[tokio::test]
async fn a_message_behind_a_block_is_held_back_and_not_ended() {
    let friends = Friends::new().await;
    let start = friends.start;
    let (mine, profile) = (&friends.pair.store_a, &friends.pair.profile_a);
    let bob = friends.pair.profile_b.document().profile_did.clone();
    friends
        .write("m-1", "hello?", None, &[], start)
        .await
        .unwrap();
    let shown = |now: u64| {
        let message = friends.alices_chat().details(None, now).unwrap().messages[0].clone();
        let conversation = &friends.pair.conversation_id;
        let read = friends
            .alice
            .message_summaries(mine, profile, conversation, now)
            .unwrap();
        (message.state, message.waits_for, read[0].delivery_state)
    };
    let friends_home = Some(WaitsFor::FriendsHome);
    let waiting = (MessageState::Waiting, friends_home, "pending");
    assert_eq!(shown(start), waiting);
    mine.block_person(&bob, "Bob", None, start).unwrap();
    // Also after the day of its envelope: Home signs it again.
    for now in [start + 1, start + 2 * DAY] {
        assert_eq!(shown(now), (MessageState::Held, None, "pending"));
    }
    mine.unblock_person(&bob).unwrap();
    assert_eq!(shown(start + 2 * DAY), waiting);

    mine.block_person(&bob, "Bob", None, start + 2).unwrap();
    friends
        .pair
        .service_a
        .remove_contact(mine, profile, &bob, start + 3)
        .await
        .unwrap();
    let ended = (MessageState::Ended, None, "expired");
    assert_eq!(shown(start + 4), ended);
    mine.unblock_person(&bob).unwrap();
    assert_eq!(shown(start + 4), ended);
}

/// Without the person's order Home keeps to the day of the envelope, as before.
#[tokio::test]
async fn a_message_without_an_order_ends_after_its_day() {
    let friends = Friends::new().await;
    let start = friends.start;
    friends
        .alice
        .persist_outgoing_for_test(
            &friends.pair.profile_a.document().profile_did,
            "older",
            &friends.pair.conversation_id,
            &friends.pair.profile_b.document().profile_did,
            "sent before the update",
            start,
        )
        .unwrap();
    friends.turn(true);
    friends.pass(start).await;
    assert_eq!(friends.calls(DIRECT_MESSAGE_PROVIDER_OP), 0);
    let state = |now| friends.alices_chat().details(None, now).unwrap().messages[0].state;
    assert_eq!(state(start), MessageState::Waiting);
    assert_eq!(state(start + DAY + 1), MessageState::Ended);
}

/// A Home that goes back to the version before opens its messages: the file it
/// knows holds only the form that it knows.
#[tokio::test]
async fn the_version_before_still_opens_the_messages_that_it_knows() {
    let friends = Friends::new().await;
    let start = friends.start;
    friends
        .write("m-1", "plain", None, &[], start)
        .await
        .unwrap();
    let store = friends.alices_store();
    let id = friends.alices_chat().details(None, start).unwrap().messages[0]
        .message_id
        .clone();
    friends
        .write("m-2", "answer", Some(&id), &[], start + 1)
        .await
        .unwrap();
    friends.pass(start + 1).await;
    let file = |object: &str| -> DirectMessageState {
        serde_json::from_slice(&store.read_chat_object(object).unwrap().unwrap()).unwrap()
    };
    let known = file(DIRECT_MESSAGE_STATE_OBJECT);
    assert_eq!(known.schema, DIRECT_MESSAGE_STATE_SCHEMA);
    assert_eq!(known.messages.len(), 1);
    for entry in &known.messages {
        let (_, message) = stored_message(entry).unwrap();
        let payload: DirectMessagePayload = serde_json::from_value(message.payload).unwrap();
        assert_eq!(payload.request_id, "m-1");
    }
    let newer = file(NEWER_MESSAGE_STATE_OBJECT);
    assert_eq!(newer.schema, NEWER_MESSAGE_STATE_SCHEMA);
    assert_eq!(newer.messages.len(), 1);
    let shown = friends.alices_chat().details(None, start + 1).unwrap();
    let texts: Vec<_> = shown.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["plain", "answer"]);

    // A message that moves from one file to the other is there once, also when
    // Home stopped between the two writes.
    let plain_before = store
        .read_chat_object(DIRECT_MESSAGE_STATE_OBJECT)
        .unwrap()
        .unwrap();
    friends.turn(true);
    friends.way.lose_receipts.store(true, Ordering::SeqCst);
    friends.pass(start + 2 * DAY).await;
    assert!(file(DIRECT_MESSAGE_STATE_OBJECT).messages.is_empty());
    store
        .write_chat_object(DIRECT_MESSAGE_STATE_OBJECT, &plain_before)
        .unwrap();
    assert_eq!(store.records().unwrap().len(), 2);
}

#[tokio::test]
async fn a_full_store_never_gives_up_a_message_that_waits() {
    let friends = Friends::new().await;
    let start = friends.start;
    friends
        .write("m-1", "waits", None, &[], start)
        .await
        .unwrap();
    let store = friends.alices_store();
    let bob = friends.pair.profile_b.document().profile_did.clone();
    let late = start + 2 * DAY;
    for index in 0..3 {
        let envelope = friends
            .alice
            .persist_outgoing_for_test(
                &friends.pair.profile_a.document().profile_did,
                &format!("other-{index}"),
                &friends.pair.conversation_id,
                &bob,
                "older ones without an order",
                start + 1 + index,
            )
            .unwrap();
        assert!(!envelope.is_empty());
    }
    let newest = prepare_direct_message(
        &friends.pair.key_a,
        &friends.pair.service_a.network_profile(),
        &friends.pair.profile_a,
        DirectMessageIntent {
            request_id: "newest",
            conversation_id: &friends.pair.conversation_id,
            recipient_profile_did: &bob,
            text: "newest",
        },
        late,
    )
    .unwrap();
    store
        .persist_message_with_limits(&newest, false, late, 2, MAX_DIRECT_MESSAGE_STATE_BYTES)
        .unwrap();
    let kept = friends.alices_chat().details(None, late).unwrap();
    let texts: Vec<_> = kept.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["waits", "newest"]);

    // Notes that cannot be read do not say that nothing waits.
    store.write_chat_object(NOTES_OBJECT, b"{}").unwrap();
    let refused = store.persist_message_with_limits(
        &friends.envelope("one-more", false, late),
        false,
        late,
        2,
        MAX_DIRECT_MESSAGE_STATE_BYTES,
    );
    assert!(refused.is_err());
    let kept = friends.alices_chat().details(None, late).unwrap();
    let texts: Vec<_> = kept.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["waits", "newest"]);
}

/// What can happen to Alice's full store. A message is named by its words, and
/// `true` is the form that goes into the newer one of the two files.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Comes(bool),
    SignedAgain(&'static str, bool),
    Arrives(&'static str),
    Deleted(&'static str),
}

const CHANGES: [Change; 8] = [
    Change::Comes(false),
    Change::Comes(true),
    Change::SignedAgain("plain", true),
    Change::SignedAgain("newer", false),
    Change::Arrives("plain"),
    Change::Arrives("newer"),
    Change::Deleted("plain"),
    Change::Deleted("newer"),
];

/// Alice's files at one moment, and what must be true of them then.
#[derive(Clone)]
struct Moment {
    files: Vec<Vec<u8>>,
    waits: BTreeSet<String>,
    deleted: BTreeSet<String>,
}

const FULL: usize = 6;
const ALICES_FILES: [&str; 3] = [
    NOTES_OBJECT,
    DIRECT_MESSAGE_STATE_OBJECT,
    NEWER_MESSAGE_STATE_OBJECT,
];

impl Friends {
    fn envelope(&self, words: &str, newer: bool, at: u64) -> Vec<u8> {
        let content = DirectMessageContent {
            request_id: words.to_string(),
            text: words.to_string(),
            written_at: newer.then_some(at),
            ..DirectMessageContent::default()
        };
        let bob = &self.pair.profile_b.document().profile_did;
        prepare_direct_content(
            &self.pair.key_a,
            &self.pair.service_a.network_profile(),
            &self.pair.profile_a,
            (&self.pair.conversation_id, bob),
            &content,
            at,
        )
        .unwrap()
    }

    /// Alice's three files as they are now, or put back to another moment.
    fn files(&self, back_to: Option<&Vec<Vec<u8>>>) -> Vec<Vec<u8>> {
        let store = self.alices_store();
        let read = |object: &str| store.read_chat_object(object).unwrap();
        for (object, bytes) in ALICES_FILES.iter().zip(back_to.into_iter().flatten()) {
            if read(object).as_ref() != Some(bytes) {
                store.write_chat_object(object, bytes).unwrap();
            }
        }
        ALICES_FILES.map(|object| read(object).unwrap()).to_vec()
    }

    /// Makes one change, and returns every moment at which Home can stop in it,
    /// in the order in which it wrote its files. The last one is the whole change.
    fn moments_of(&self, before: &Moment, change: Change, new: &str, now: u64) -> Vec<Moment> {
        let store = self.alices_store();
        let mut moment = before.clone();
        self.files(Some(&before.files));
        let written = writes(&store.data_root).len();
        let bytes = MAX_DIRECT_MESSAGE_STATE_BYTES;
        match change {
            Change::Comes(newer) => {
                let envelope = self.envelope(new, newer, now);
                store
                    .persist_message_with_limits(&envelope, false, now, FULL, bytes)
                    .unwrap();
            }
            Change::SignedAgain(words, newer) => {
                let envelope = self.envelope(words, newer, now);
                assert!(store.sign_again(words, &envelope, now, FULL).unwrap());
            }
            Change::Arrives(words) => {
                moment.waits.remove(words);
                let sent = store.sent_message(words).unwrap().unwrap();
                let message = crate::collaboration_protocol::verify_stored_collaboration_message(
                    &sent.envelope,
                    &store.network,
                    "chat",
                )
                .unwrap();
                let at = message.envelope().payload.created_at;
                let receipt = receipt_for(&self.pair.key_b, &message, at).unwrap();
                let hash = message.envelope_sha256();
                store
                    .persist_receipt_with_limits(hash, &receipt, now, FULL, bytes)
                    .unwrap();
            }
            Change::Deleted(words) => {
                moment.waits.remove(words);
                moment.deleted.insert(words.to_string());
                let shown = self.alices_chat().details(None, now).unwrap().messages;
                let message = shown.iter().find(|message| message.text == words).unwrap();
                self.alices_chat().delete(&message.message_id).unwrap();
            }
        }
        if !matches!(change, Change::Deleted(_)) {
            assert!(store.load().unwrap().unwrap().messages.len() <= FULL);
        }
        let after = self.files(None);
        let paths = ALICES_FILES.map(|object| store.chat_object_path(object).unwrap());
        let mut moments = Vec::new();
        for path in &writes(&store.data_root)[written..] {
            let index = paths.iter().position(|known| known == path).unwrap();
            moment.files[index].clone_from(&after[index]);
            moments.push(moment.clone());
        }
        let whole = moments.last_mut().unwrap();
        assert!(whole.files == after);
        if matches!(change, Change::Comes(_)) {
            whole.waits.insert(new.to_string());
        }
        moments
    }

    /// Home starts at this moment: what Chat shows then.
    fn check_moment(&self, moment: &Moment, now: u64, story: &str) {
        self.files(Some(&moment.files));
        let shown = self.alices_chat().details(None, now).expect(story).messages;
        let words: BTreeSet<_> = shown.iter().map(|message| &message.text).collect();
        assert_eq!(
            words.len(),
            shown.len(),
            "{story}: a message is there twice"
        );
        for wanted in &moment.waits {
            let found = shown.iter().find(|message| message.text == *wanted);
            let state = found.map(|message| message.state);
            assert_eq!(state, Some(MessageState::Waiting), "{story}: {wanted}");
        }
        for deleted in &moment.deleted {
            assert!(!words.contains(deleted), "{story}: {deleted} is back");
        }
    }
}

/// Every order in which a change to a full store, a stop of Home in the middle
/// of it, and the next change with a stop of its own can meet. The store is full
/// or holds more, and the oldest messages lie in one file or in the other.
#[tokio::test]
async fn a_full_store_keeps_what_waits_whenever_home_stops() {
    let friends = Friends::new().await;
    let store = friends.alices_store();
    // The time of the pass counts: by the clock of this computer nothing has ended.
    let (wrote, now) = (friends.start - 60 * 60, friends.start + 2 * DAY);
    for words in ["plain", "newer"] {
        store
            .note_waiting(Waiting {
                request_id: words.to_string(),
                conversation_id: friends.pair.conversation_id.clone(),
                written_at: wrote,
                needs_newer_home: false,
                behind: None,
            })
            .unwrap();
    }
    let notes = store.read_chat_object(NOTES_OBJECT).unwrap().unwrap();
    let entry = |words: &str, newer: bool, recorded_at: u64| StoredMessage {
        envelope: encode(&friends.envelope(words, newer, wrote)),
        incoming: false,
        recorded_at,
    };
    let mut pairs = 0;
    for (held, oldest_are_newer) in [
        (FULL, false),
        (FULL, true),
        (FULL + 3, false),
        (FULL + 3, true),
    ] {
        let mut messages = Vec::new();
        for index in 0..held - 2 {
            let newer = (index < 4) == oldest_are_newer;
            let recorded_at = wrote - 100 + index as u64;
            messages.push(entry(&format!("ended-{index}"), newer, recorded_at));
        }
        messages.push(entry("plain", false, wrote));
        messages.push(entry("newer", true, wrote));
        let (plain, newer) = parted(DirectMessageState {
            schema: DIRECT_MESSAGE_STATE_SCHEMA.to_string(),
            network_id: store.network.profile().network_id.clone(),
            local_profile_did: store.local_profile_did().to_string(),
            messages,
            receipts: Vec::new(),
        })
        .unwrap();
        let start = Moment {
            files: vec![
                notes.clone(),
                serde_json::to_vec(&plain).unwrap(),
                serde_json::to_vec(&newer).unwrap(),
            ],
            waits: ["plain", "newer"].map(str::to_string).into(),
            deleted: BTreeSet::new(),
        };
        let possible = |moment: &Moment, change: Change| match change {
            Change::Comes(_) => true,
            Change::SignedAgain(words, _) | Change::Arrives(words) | Change::Deleted(words) => {
                moment.waits.contains(words)
            }
        };
        for first in CHANGES {
            for (stop, between) in friends
                .moments_of(&start, first, "first", now)
                .iter()
                .enumerate()
            {
                let story = format!("{held} held, {oldest_are_newer}, {first:?} up to {stop}");
                friends.check_moment(between, now, &story);
                for second in CHANGES {
                    if !possible(between, second) {
                        continue;
                    }
                    pairs += 1;
                    for (stop, moment) in friends
                        .moments_of(between, second, "second", now)
                        .iter()
                        .enumerate()
                    {
                        let story = format!("{story}, then {second:?} up to {stop}");
                        friends.check_moment(moment, now, &story);
                    }
                }
            }
        }
    }
    assert!(pairs > 300, "only {pairs} pairs of changes were possible");
}

/// Home stops between the writes of its two message files, while the store is
/// full. Every message stays readable, one can be deleted, one that waits still
/// arrives, and the store is back at its limit.
#[tokio::test]
async fn a_store_full_of_messages_opens_after_home_stopped_between_its_two_files() {
    full_store_opens_after_a_stop(3).await;
}

/// The same, with fewer and longer messages.
#[tokio::test]
async fn a_store_full_of_bytes_opens_after_home_stopped_between_its_two_files() {
    full_store_opens_after_a_stop(8_000).await;
}

async fn full_store_opens_after_a_stop(width: usize) {
    let friends = Friends::new().await;
    let start = friends.start;
    let old = start - 3 * DAY;
    let store = friends.alices_store();
    let me = &friends.pair.profile_a;
    let text = |name: &str| format!("{name:.<width$}");
    let mut full = DirectMessageState {
        schema: DIRECT_MESSAGE_STATE_SCHEMA.to_string(),
        network_id: store.network.profile().network_id.clone(),
        local_profile_did: me.document().profile_did.clone(),
        messages: Vec::new(),
        receipts: Vec::new(),
    };
    let mut bytes = serde_json::to_vec(&full).unwrap().len();
    let mut last_id = String::new();
    while full.messages.len() < MAX_DIRECT_MESSAGES {
        let envelope = prepare_direct_message(
            &friends.pair.key_a,
            &store.network,
            me,
            DirectMessageIntent {
                request_id: &format!("old-{}", full.messages.len()),
                conversation_id: &friends.pair.conversation_id,
                recipient_profile_did: &friends.pair.profile_b.document().profile_did,
                text: &text("old"),
            },
            old,
        )
        .unwrap();
        let entry = StoredMessage {
            envelope: encode(&envelope),
            incoming: false,
            recorded_at: old,
        };
        bytes += serde_json::to_vec(&entry).unwrap().len() + 1;
        if bytes > MAX_DIRECT_MESSAGE_STATE_BYTES {
            break;
        }
        last_id = stored_message(&entry).unwrap().1.message_id;
        full.messages.push(entry);
    }
    let full = serde_json::to_vec(&full).unwrap();
    let over_its_limit = || {
        let state = store.load().unwrap().unwrap();
        state.messages.len() > MAX_DIRECT_MESSAGES
            || serde_json::to_vec(&state).unwrap().len() > MAX_DIRECT_MESSAGE_STATE_BYTES
    };
    store
        .write_chat_object(DIRECT_MESSAGE_STATE_OBJECT, &full)
        .unwrap();
    for request in ["m-1", "m-2"] {
        friends
            .write(request, &text(request), Some(&last_id), &[], start)
            .await
            .unwrap();
    }
    // The newer file is written, the change to the other one is not.
    store
        .write_chat_object(DIRECT_MESSAGE_STATE_OBJECT, &full)
        .unwrap();
    assert!(over_its_limit());

    let shown = friends.alices_chat().details(None, start).unwrap().messages;
    let texts: Vec<_> = shown.iter().map(|message| message.text.clone()).collect();
    assert_eq!(texts[texts.len() - 3..], ["old", "m-1", "m-2"].map(text));
    let first = &shown[shown.len() - 2].message_id;
    friends.alices_chat().delete(first).unwrap();
    assert!(over_its_limit());

    // The one that still waits gets a new envelope, and makes room itself.
    let late = start + 2 * DAY;
    friends.turn(true);
    friends.way.lose_receipts.store(true, Ordering::SeqCst);
    friends.pass(late).await;
    assert_eq!(friends.bobs_summaries(late), [text("m-2")]);
    assert!(!over_its_limit());
}

#[tokio::test]
async fn a_change_to_one_persons_messages_keeps_nobody_else_waiting() {
    let friends = Friends::new().await;
    let lock = friends.alices_store().mutation_lock();
    let _change = lock.lock().unwrap();
    assert!(friends.alices_store().mutation_lock().try_lock().is_err());
    assert!(friends.bobs_store().mutation_lock().try_lock().is_ok());
}

/// The new envelope stands before a message that was written later. What may go
/// from a full store is what has ended by now, not what had ended at that time.
#[tokio::test]
async fn a_waiting_message_makes_room_by_the_time_of_now() {
    let friends = Friends::new().await;
    let now = friends.start;
    let hour = 60 * 60;
    for (id, at) in [("m-1", now - 2 * DAY), ("m-2", now - 20 * hour)] {
        let sent = friends.write(id, id, None, &[], at).await;
        assert_eq!(sent, Ok(DirectDeliveryStatus::Pending));
    }
    let store = friends.alices_store();
    let mut state = store.load().unwrap().unwrap();
    while state.messages.len() <= MAX_DIRECT_MESSAGES {
        let ended = now - DAY - hour;
        let envelope = prepare_direct_message(
            &friends.pair.key_a,
            &store.network,
            &friends.pair.profile_a,
            DirectMessageIntent {
                request_id: &format!("old-{}", state.messages.len()),
                conversation_id: &friends.pair.conversation_id,
                recipient_profile_did: &friends.pair.profile_b.document().profile_did,
                text: "old",
            },
            ended,
        )
        .unwrap();
        state.messages.push(StoredMessage {
            envelope: encode(&envelope),
            incoming: false,
            recorded_at: ended,
        });
    }
    store
        .write_chat_object(
            DIRECT_MESSAGE_STATE_OBJECT,
            &serde_json::to_vec(&state).unwrap(),
        )
        .unwrap();

    friends.turn(true);
    friends.pass(now).await;
    assert_eq!(friends.bobs_summaries(now), ["m-1", "m-2"]);
    assert_eq!(
        store.load().unwrap().unwrap().messages.len(),
        MAX_DIRECT_MESSAGES
    );
}

#[tokio::test]
async fn an_answer_shows_the_words_of_this_homes_own_copy() {
    let friends = Friends::new().await;
    friends.turn(true);
    let start = friends.start;
    friends
        .write("m-1", "Saturday at three?", None, &[], start)
        .await
        .unwrap();
    let first = friends.alices_chat().details(None, start).unwrap().messages[0]
        .message_id
        .clone();
    friends
        .write("m-2", "or at four", Some(&first), &[], start + 1)
        .await
        .unwrap();
    friends.pass(start + 1).await;
    for (chat, own) in [(friends.alices_chat(), true), (friends.bobs_chat(), false)] {
        let messages = chat.details(None, start + 1).unwrap().messages;
        let answers = messages[1].answers.clone().unwrap();
        assert_eq!(answers.own, own);
        assert_eq!(answers.text.as_deref(), Some("Saturday at three?"));
        assert_eq!(answers.message_id.as_ref(), Some(&messages[0].message_id));
    }
    // Bob deletes the first one: the answer then shows no words of it.
    let bobs = friends.bobs_chat();
    bobs.delete(&bobs.details(None, start).unwrap().messages[0].message_id)
        .unwrap();
    let answers = bobs.details(None, start).unwrap().messages[0]
        .answers
        .clone()
        .unwrap();
    assert_eq!((answers.text, answers.message_id), (None, None));
    let unknown = friends.write("m-3", "to nothing", Some("no-such-message"), &[], start + 2);
    assert_eq!(unknown.await, Err(DirectApiError::InvalidRequest));
}

#[tokio::test]
async fn the_same_request_with_another_photo_is_another_intent() {
    let friends = Friends::new().await;
    let start = friends.start;
    let (one, two) = (friends.photo("1.jpg", 50), friends.photo("2.jpg", 60));
    let write = |file: &DirectFile| {
        let files = vec![file.id.clone()];
        let friends = &friends;
        async move { friends.write("m-1", "", None, &files, start).await }
    };
    assert_eq!(write(&one).await, Ok(DirectDeliveryStatus::Pending));
    assert_eq!(write(&one).await, Ok(DirectDeliveryStatus::Pending));
    assert_eq!(write(&two).await, Err(DirectApiError::IntentConflict));
    let missing = friends
        .write("m-2", "", None, &["f".repeat(32)], start)
        .await;
    assert_eq!(missing, Err(DirectApiError::InvalidRequest));
    let shown = friends.alices_chat().details(None, start).unwrap();
    assert_eq!(shown.messages.len(), 1);
    assert_eq!(friends.alices_store().notes().unwrap().waiting.len(), 1);
}

#[tokio::test]
async fn sealed_chat_keeps_the_caption_and_clears_only_ordinary_unread_marks_in_view() {
    let friends = Friends::new().await;
    friends.turn(true);
    let now = friends.start;
    let photo = friends.photo("beach.jpg", 100);
    friends
        .write("m-1", "A spot", None, &[photo.id], now)
        .await
        .unwrap();
    // A photo goes in a try of its own, after the answer to the press.
    friends.pass(now).await;
    let chat = friends.bobs_chat();
    let look = || chat.details(None, now).unwrap();
    let rows = look().messages;
    assert_eq!(rows[0].text, "A spot");
    assert_eq!(rows[0].files[0].name, "beach.jpg");
    assert_eq!(rows[0].files[0].media_type, "image/jpeg");
    assert_eq!(friends.bobs_summaries(now), ["A spot"]);
    assert_eq!(look().unread, 1, "looking alone reads nothing");
    let seen = BTreeSet::from([rows[0].request_id.as_str()]);
    chat.mark_seen(&BTreeSet::new(), true).unwrap();
    assert_eq!(look().unread, 1, "one that came since stays unread");
    chat.mark_seen(&seen, false).unwrap();
    assert_eq!(look().unread, 0);
    chat.mark_unread_from(&rows[0].message_id).unwrap();
    chat.mark_seen(&seen, false).unwrap();
    assert_eq!(
        look().unread,
        1,
        "their own mark stays while the chat is open"
    );
    chat.mark_seen(&seen, true).unwrap();
    assert_eq!(look().unread, 0, "until they open the chat again");
}

/// A message that finds no room leaves no mark. The mark of one that is not here goes
/// when the chat is read. No message comes in while Home looks which ones are here, so
/// that the mark of a new one is not taken for such a one.
#[tokio::test]
async fn no_mark_stays_of_a_message_that_is_not_here() {
    let friends = Friends::new().await;
    let now = friends.start;
    let pair = &friends.pair;
    let (alice, bob) = (&pair.profile_a, &pair.profile_b);
    for index in 0..LIVE_INCOMING_STORE_PARTS {
        friends
            .bob
            .persist_outgoing_for_test(
                &bob.document().profile_did,
                &format!("own-{index}"),
                &pair.conversation_id,
                &alice.document().profile_did,
                "waits",
                now,
            )
            .unwrap();
    }
    let store = friends.bobs_store();
    let envelope = friends.envelope("words", false, now);
    let limit = LIVE_INCOMING_STORE_PARTS;
    let refused = store
        .persist_message_with_limits(&envelope, true, now, limit, MAX_DIRECT_MESSAGE_STATE_BYTES)
        .unwrap_err();
    assert!(refused.to_string().contains("no safely prunable"));
    let marks = || {
        let overview = friends.bob.chat_overview(&pair.store_b, bob).unwrap();
        overview.conversations[0].unread
    };
    assert_eq!(marks(), 0);

    let marked = |id: &str| {
        store
            .note_unread(&pair.conversation_id, id, "", false)
            .unwrap()
    };
    assert!(store.persist_message(&envelope, true, now).unwrap());
    assert!(marked("words") && marked("not-here"));
    assert_eq!(marks(), 2);
    let chat = friends.bobs_chat();
    let details = chat.details(None, now).unwrap();
    assert_eq!((details.unread, details.marked), (1, true));
    chat.mark_seen(&BTreeSet::new(), true).unwrap();
    assert_eq!(marks(), 1, "the one that is here was not in view");

    // While a message is being saved, whoever reads waits for it.
    let coming = friends.envelope("coming", false, now);
    let lock = store.mutation_lock();
    let saving = lock.lock().unwrap();
    assert!(marked("coming"));
    std::thread::scope(|scope| {
        let reads = scope.spawn(|| chat.mark_seen(&BTreeSet::from(["words"]), true));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!reads.is_finished());
        drop(saving);
        reads.join().unwrap().unwrap();
    });
    // It never came. When it does after all, it is new.
    assert_eq!(marks(), 0);
    assert!(store.persist_message(&coming, true, now).unwrap());
    assert!(marked("coming"));
    assert_eq!(marks(), 1);
    assert_eq!(chat.details(None, now).unwrap().unread, 1);
}

/// Bob's Home stopped after it marked "one" as new and before its receipt, and Bob
/// read it. An older Home sends "two" before it sends "one" again. Only "two" is new,
/// also when an earlier version of Bob's Home noted "one" by its name alone.
#[tokio::test]
async fn what_was_read_is_not_new_again_when_a_later_message_came_first() {
    for by_name in [false, true] {
        let friends = Friends::new().await;
        let start = friends.start;
        let store = friends.bobs_store();
        let conversation = &friends.pair.conversation_id;
        let device = &friends.way.alice_device;
        let one = friends.envelope("one", false, start);
        assert!(store.persist_message(&one, true, start).unwrap());
        let content = DirectMessageContent {
            request_id: "one".into(),
            text: "one".into(),
            ..DirectMessageContent::default()
        };
        let said = super::notes::mark_of(&content);
        assert!(store
            .note_unread(conversation, "one", &said, false)
            .unwrap());
        if by_name {
            let name = (conversation.clone(), "one".to_string());
            store
                .note(|notes| notes.told_lately = [name].into())
                .unwrap();
        }
        let chat = friends.bobs_chat();
        assert_eq!(chat.details(None, start).unwrap().unread, 1);
        chat.mark_seen(&BTreeSet::from(["one"]), true).unwrap();
        assert_eq!(chat.details(None, start).unwrap().unread, 0);

        let two = friends.envelope("two", false, start + 1);
        friends.bob.receive(&two, device, start + 1).unwrap();
        friends.bob.receive(&one, device, start + 2).unwrap();
        let details = chat.details(None, start + 2).unwrap();
        assert_eq!(details.unread, 1);
        assert_eq!(
            details.first_unread.as_deref(),
            Some(&*details.messages[1].message_id)
        );
        assert_eq!(details.messages[1].text, "two");
    }
}

/// Home remembers which messages it marked as new, but not without end, however many
/// chats there are. The oldest gives way.
#[tokio::test]
async fn home_remembers_a_bounded_number_of_messages_that_it_marked() {
    let friends = Friends::new().await;
    let store = friends.bobs_store();
    let chat = |at: usize| format!("direct:{}", at % 7);
    store
        .note(|notes| {
            for at in 0..MAX_TOLD + 5 {
                notes.told_lately.push_back((chat(at), format!("m-{at}")));
            }
        })
        .unwrap();
    let again = |at: usize| store.note_unread(&chat(at), &format!("m-{at}"), "", true);
    assert_eq!(store.notes().unwrap().told_lately.len(), MAX_TOLD);
    // The oldest that it still knows is not new again, nor is the newest.
    assert!(!again(5).unwrap());
    assert!(!again(MAX_TOLD + 4).unwrap());
    // One that gave way is, and it takes the place of the oldest.
    assert!(again(4).unwrap());
    assert_eq!(store.notes().unwrap().told_lately.len(), MAX_TOLD);
    assert!(again(5).unwrap());
}

#[tokio::test]
async fn unread_marks_count_clear_and_come_back_when_the_person_wants() {
    let friends = Friends::new().await;
    friends.turn(true);
    let start = friends.start;
    for index in 0..3 {
        let id = format!("m-{index}");
        friends
            .write(&id, &id, None, &[], start + index)
            .await
            .unwrap();
    }
    let bobs = friends.bobs_chat();
    let details = bobs.details(None, start).unwrap();
    assert_eq!(details.unread, 3);
    assert_eq!(
        details.first_unread.as_ref(),
        Some(&details.messages[0].message_id)
    );
    let overview = friends
        .bob
        .chat_overview(&friends.pair.store_b, &friends.pair.profile_b)
        .unwrap();
    assert_eq!(
        (
            overview.conversations[0].unread,
            overview.conversations[0].waiting
        ),
        (3, 0)
    );
    bobs.mark_read().unwrap();
    assert_eq!(bobs.details(None, start).unwrap().unread, 0);
    bobs.mark_unread_from(&details.messages[1].message_id)
        .unwrap();
    let again = bobs.details(None, start).unwrap();
    assert_eq!(
        (again.unread, again.first_unread),
        (2, Some(details.messages[1].message_id.clone()))
    );
    // One's own messages are never unread.
    let alices = friends.alices_chat();
    let own = alices.details(None, start).unwrap().messages[2]
        .message_id
        .clone();
    assert_eq!(
        alices.mark_unread_from(&own),
        Err(DirectApiError::InvalidRequest)
    );
}

#[tokio::test]
async fn a_search_looks_into_this_chat_alone_and_finds_far_back() {
    let friends = Friends::new().await;
    let start = friends.start;
    let photo = friends.photo("Lake House.jpg", 50);
    friends
        .write("m-0", "", None, std::slice::from_ref(&photo.id), start)
        .await
        .unwrap();
    for index in 1..=12 {
        let id = format!("m-{index}");
        let text = if index == 4 {
            "the LAKE at noon"
        } else {
            "words"
        };
        friends
            .write(&id, text, None, &[], start + index)
            .await
            .unwrap();
    }
    // The same words with somebody else.
    friends
        .alice
        .persist_outgoing_for_test(
            &friends.pair.profile_a.document().profile_did,
            "elsewhere",
            "direct:other",
            &friends.pair.profile_b.document().profile_did,
            "another lake",
            start,
        )
        .unwrap();
    let chat = friends.alices_chat();
    let found = chat.search("  lake ").unwrap();
    assert_eq!(found.count, 2);
    assert_eq!(found.messages[0].text, "the LAKE at noon");
    assert_eq!(found.messages[1].text, "Lake House.jpg");
    let around = chat
        .details(Some(&found.messages[1].message_id), start)
        .unwrap();
    assert_eq!(around.messages.len(), 9);
    assert_eq!(chat.search("sea").unwrap().count, 0);
    assert_eq!(chat.search(" "), Err(DirectApiError::InvalidRequest));
    assert!(friends
        .alice
        .chat(
            &friends.pair.store_a,
            &friends.pair.profile_a,
            "direct:other"
        )
        .is_err());
}

#[tokio::test]
async fn quiet_hours_belong_to_one_person_and_reach_whoever_raises_a_notice() {
    let friends = Friends::new().await;
    let (store, profile) = (&friends.pair.store_b, &friends.pair.profile_b);
    let night = QuietHours {
        from: 1320,
        to: 420,
    };
    assert_eq!(super::notes::quiet_hours_of(store), None);
    friends
        .bob
        .set_quiet_hours(store, profile, Some(night))
        .unwrap();
    assert_eq!(super::notes::quiet_hours_of(store), Some(night));
    assert_eq!(super::notes::quiet_hours_of(&friends.pair.store_a), None);
    let wrong = QuietHours { from: 60, to: 60 };
    assert_eq!(
        friends.bob.set_quiet_hours(store, profile, Some(wrong)),
        Err(DirectApiError::InvalidRequest)
    );
    friends.bob.set_quiet_hours(store, profile, None).unwrap();
    assert_eq!(super::notes::quiet_hours_of(store), None);
}

#[test]
fn a_document_is_no_photo_whatever_its_name_says() {
    let file = DirectFile {
        id: "a".repeat(32),
        name: "beach.jpg".into(),
        media_type: ANY_FILE.into(),
        size: 1,
        sha256: "b".repeat(64),
    };
    assert!(!file.is_photo());
}

/// Home delivers without anybody signed in, and stops with the last passkey.
#[tokio::test]
async fn a_waiting_message_goes_on_without_a_session_and_stops_with_the_passkey() {
    use crate::collaboration_discovery_runtime::tests::durable_profile_peer_pair;
    let temp = tempfile::tempdir().unwrap();
    let pair = durable_profile_peer_pair(temp.path()).await;
    let home = pair.store_a.data_root();
    pair.service_a
        .register_runtime_owned_contexts(home)
        .unwrap();
    pair.service_b
        .register_runtime_owned_contexts(pair.store_b.data_root())
        .unwrap();
    let alice = pair.service_a.direct_message_service();
    let start = now_ts();
    let way = Arc::new(WayToBob {
        alice_device: crate::crypto::encode_signing_key_did(&pair.identity_a.device_key),
        bob: pair.service_b.direct_message_service(),
        on: AtomicBool::new(false),
        older: AtomicBool::new(false),
        lose_receipts: AtomicBool::new(false),
        calls_left: AtomicU64::new(u64::MAX),
        clock: AtomicU64::new(start),
        calls: Mutex::new(Vec::new()),
    });
    let registry = alice.inner.registry.held().unwrap();
    registry.set_carrier_invoker(way.clone()).await;
    let profile = pair.identity_a.profile.document().profile_did.clone();
    let context = alice.context(&profile, start).unwrap();
    assert!(matches!(
        context.authority,
        DirectContextAuthority::RuntimeOwned { .. }
    ));
    let write = |id: &'static str| {
        let (alice, context, conversation) = (&alice, &context, &pair.conversation_id);
        async move {
            let intent = DirectSendIntent {
                request_id: id,
                conversation_id: conversation,
                text: id,
                retry_existing: false,
                now: start,
            };
            alice
                .send_with_context(context, intent, DirectExtras::default())
                .await
                .unwrap()
        }
    };
    assert_eq!(write("evening").await, DirectDeliveryStatus::Pending);
    way.on.store(true, Ordering::SeqCst);
    alice.heard_from(&pair.conversation_id);
    alice.deliver_waiting_to_the_end(start).await;
    assert!(context.message_store.notes().unwrap().waiting.is_empty());

    way.on.store(false, Ordering::SeqCst);
    write("late").await;
    crate::auth::revoke_passkey_binding(home, &pair.identity_a.proof_binding_id, start).unwrap();
    way.on.store(true, Ordering::SeqCst);
    let calls = way.calls.lock().unwrap().len();
    alice.heard_from(&pair.conversation_id);
    alice.deliver_waiting_to_the_end(start).await;
    assert_eq!(way.calls.lock().unwrap().len(), calls);
    assert_eq!(context.message_store.notes().unwrap().waiting.len(), 1);
}

/// Puts Bob on hold on Alice's Home: a new identity key with no proof yet.
fn put_bob_on_hold(friends: &Friends, now: u64) {
    use crate::collaboration_contact_store::ContactStoreWrite;
    use crate::collaboration_profile_authority::renewed_profile_for_test;
    use crate::identity_renewal::sign_renewal_step;
    use elastos_runtime::signature::{generate_keypair, SigningKey};

    let mut seed = friends.pair.key_b.to_bytes();
    seed[0] ^= 0xA5;
    seed[31] ^= 0x5A;
    let current = SigningKey::from_bytes(&seed);
    let did = friends.pair.profile_b.document().profile_did.clone();
    let device = crate::crypto::encode_signing_key_did(&friends.pair.key_b);
    let renewal = generate_keypair().0;
    let new_key = generate_keypair().0;
    let next = generate_keypair().0;
    let steps = sign_renewal_step(
        &did,
        &[],
        &current,
        &renewal,
        &new_key,
        &crate::crypto::encode_signing_key_did(&next),
    )
    .unwrap();
    let renewed =
        renewed_profile_for_test(&new_key, &friends.pair.profile_b, &steps, &device, now).unwrap();
    let bytes = serde_json::to_vec(renewed.signed_envelope()).unwrap();
    assert_eq!(
        friends
            .pair
            .store_a
            .apply_accepted_profile_chain(&[bytes], &device, now)
            .unwrap(),
        ContactStoreWrite::OnHold
    );
    let snapshot = friends.pair.store_a.snapshot().unwrap();
    assert!(snapshot.contacts().is_empty());
    assert_eq!(snapshot.on_hold().len(), 1);
}

fn unfinished_friend_file(n: u8) -> (DirectFile, Vec<u8>) {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
    bytes.resize(PART_BYTES, n);
    (
        DirectFile {
            id: format!("{n:032x}"),
            name: format!("part-{n}.jpg"),
            media_type: "image/jpeg".into(),
            size: (PART_BYTES + 1) as u64,
            sha256: "ab".repeat(32),
        },
        bytes,
    )
}

/// Chat lists a contact who waits for a new key. Opening that chat still
/// shows what was said, and writing stays closed.
#[tokio::test]
async fn a_contact_on_hold_stays_readable_in_chat() {
    let friends = Friends::new().await;
    let now = friends.start;
    friends
        .write("m-1", "kept words", None, &[], now)
        .await
        .unwrap();
    put_bob_on_hold(&friends, now + 1);
    let listed = friends
        .alice
        .conversation_summaries(&friends.pair.store_a)
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].on_hold && listed[0].removed);
    let chat = friends
        .alice
        .chat(
            &friends.pair.store_a,
            &friends.pair.profile_a,
            &friends.pair.conversation_id,
        )
        .unwrap();
    let shown = chat.details(None, now + 1).unwrap();
    assert_eq!(shown.messages.len(), 1);
    assert_eq!(shown.messages[0].text, "kept words");
    assert_eq!(chat.search("kept").unwrap().count, 1);
    chat.mark_read().unwrap();
    let refused = friends.write("m-2", "later", None, &[], now + 1).await;
    assert_eq!(refused, Err(DirectApiError::ForbiddenConversation));
    assert_eq!(shown.messages[0].state, MessageState::Waiting);
    friends.turn(true);
    friends.pass(now + 2).await;
    assert!(friends.bobs_summaries(now + 2).is_empty());
    assert!(friends.alices_store().notes().unwrap().waits("m-1"));
    assert_eq!(
        chat.begin_file("later.jpg", now + 1).err(),
        Some(DirectApiError::ForbiddenConversation)
    );
}

/// Damaged notes are unknown. A deleted message does not come back, and a
/// retry of a deleted request writes nothing.
#[tokio::test]
async fn damaged_notes_do_not_bring_a_deleted_message_back() {
    let friends = Friends::new().await;
    friends.turn(true);
    let now = friends.start;
    friends
        .write("m-in", "from Alice", None, &[], now)
        .await
        .unwrap();
    friends.pass(now).await;
    let envelope = friends
        .alices_store()
        .sent_message("m-in")
        .unwrap()
        .unwrap()
        .envelope;
    let bobs = friends.bobs_chat();
    let incoming = bobs.details(None, now).unwrap().messages[0]
        .message_id
        .clone();
    bobs.delete(&incoming).unwrap();
    assert!(friends.bobs_store().records().unwrap().is_empty());
    friends
        .bobs_store()
        .write_chat_object(NOTES_OBJECT, b"{}")
        .unwrap();
    let again = friends
        .bob
        .receive(&envelope, &friends.way.alice_device, now);
    assert!(again.is_err(), "damaged notes stop a second delivery");
    assert!(
        friends.bobs_store().records().unwrap().is_empty(),
        "a deleted message stayed gone"
    );

    friends
        .write("m-out", "from Alice too", None, &[], now)
        .await
        .unwrap();
    let chat = friends.alices_chat();
    let outgoing = chat
        .details(None, now)
        .unwrap()
        .messages
        .into_iter()
        .find(|message| message.request_id == "m-out")
        .unwrap()
        .message_id;
    chat.delete(&outgoing).unwrap();
    let kept = friends.alices_store().records().unwrap().len();
    friends
        .alices_store()
        .write_chat_object(NOTES_OBJECT, b"{}")
        .unwrap();
    for retry_existing in [false, true] {
        let retry = friends
            .alice
            .send_with_context(
                &friends.context(&friends.alice, &friends.pair.profile_a),
                DirectSendIntent {
                    request_id: "m-out",
                    conversation_id: &friends.pair.conversation_id,
                    text: "from Alice too",
                    retry_existing,
                    now,
                },
                DirectExtras::default(),
            )
            .await;
        assert_eq!(retry, Err(DirectApiError::Internal));
        assert_eq!(friends.alices_store().records().unwrap().len(), kept);
    }
}

/// Parallel first parts of different files stay inside the unfinished limit.
#[tokio::test]
async fn parallel_file_starts_keep_the_unfinished_limit() {
    let friends = Friends::new().await;
    let store = friends.bobs_store();
    let conversation = friends.pair.conversation_id.clone();
    let now = friends.start;
    let start = std::sync::Barrier::new(16);
    std::thread::scope(|scope| {
        for n in 0..16 {
            let (start, store, conversation) = (&start, &store, &conversation);
            scope.spawn(move || {
                let (file, bytes) = unfinished_friend_file(n);
                start.wait();
                let _ = store.keep_part(conversation, "parts", &file, Some((0, &bytes)), now);
            });
        }
    });
    let folder = store.files_folder_for_test(&conversation, Whose::Friends);
    let unfinished = std::fs::read_dir(folder)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.path().join("begun.json").exists())
        .count();
    assert_eq!(unfinished, 10);
}

/// A part that changes while the last part is hashed cannot leave a whole
/// file whose bytes are not the signed hash.
#[tokio::test]
async fn a_part_cannot_change_after_the_hash_of_the_file() {
    let friends = Friends::new().await;
    let photo = friends.photo("race.jpg", PART_BYTES + 9);
    let conversation = friends.pair.conversation_id.clone();
    let now = friends.start;
    let alice = friends.alices_store();
    let first = alice
        .read_part(&conversation, Whose::Own, &photo, 0)
        .unwrap();
    let last = alice
        .read_part(&conversation, Whose::Own, &photo, 1)
        .unwrap();
    let mut tampered = first.clone();
    tampered[4] ^= 0xff;
    let store = friends.bobs_store();
    for n in 0..40 {
        let mut photo = photo.clone();
        photo.id = format!("{n:032x}");
        let take = |index, bytes: &[u8]| {
            store.keep_part(&conversation, "race", &photo, Some((index, bytes)), now)
        };
        assert_eq!(take(0, &first).unwrap(), 1);
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                take(1, &last).unwrap();
            });
            scope.spawn(|| {
                start.wait();
                take(0, &tampered).unwrap();
            });
        });
        let whole = || {
            store
                .whole_file(&conversation, Whose::Friends, &photo)
                .unwrap()
        };
        if whole().is_none() {
            // If the changed part won, verification rejected it. A clean
            // retransmission must still work.
            assert_eq!(take(0, &first).unwrap(), 1);
            assert_eq!(take(1, &last).unwrap(), 2);
        }
        assert_eq!(whole().as_deref(), Some("image/jpeg"));
        let mut digest = sha2::Sha256::new();
        for index in 0..2 {
            let bytes = store
                .read_part(&conversation, Whose::Friends, &photo, index)
                .unwrap();
            digest.update(&bytes);
        }
        use sha2::Digest as _;
        assert_eq!(hex::encode(digest.finalize()), photo.sha256);
    }
}

#[path = "order_tests.rs"]
mod order_tests;
