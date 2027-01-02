//! Alice sends Bob a photo, and one of the two Homes stops or is killed at each
//! step of the way. Each start of a Home has nothing but its folder.

use super::super::receive::{FilePart, FILE_PART_OP};
use super::super::view::{ChatDetails, FriendChat, MessageState};
use super::super::waiting::DirectExtras;
use super::*;
use crate::collaboration_discovery_runtime::tests::{direct_peer_pair, DirectPeerPair};
use elastos_common::durable_file::stop_after;
use elastos_runtime::provider::ProviderCarrierInvoker;
use futures_util::FutureExt as _;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DAY: u64 = 24 * 60 * 60;
const LENGTH: usize = PART_BYTES + 9;

fn photo_bytes() -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
    bytes.extend((4..LENGTH).map(|index| (index / 251) as u8));
    bytes
}

/// The way from Alice's Home to the one of Bob's that runs now.
struct Way {
    alice_device: String,
    bob: Mutex<CollaborationDirectMessageService>,
    /// Calls that still go through before the way breaks off.
    calls_left: AtomicU64,
    lose_answers: AtomicBool,
    clock: AtomicU64,
    parts: AtomicU64,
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
        let gone = || ProviderError::Unavailable("no answer".to_string());
        let left = self.calls_left.load(Ordering::SeqCst);
        if left == 0 {
            return Err(gone());
        }
        self.calls_left.store(left - 1, Ordering::SeqCst);
        let bob = self.bob.lock().unwrap().clone();
        let answer = if invocation.op == DIRECT_MESSAGE_PROVIDER_OP {
            self.deliveries.fetch_add(1, Ordering::SeqCst);
            let envelope = decode(request["message"].as_str().unwrap(), "message").unwrap();
            let now = self.clock.load(Ordering::SeqCst);
            // Bob's Home has a disk of its own.
            let device = &self.alice_device;
            let receipt = std::thread::scope(|scope| {
                scope
                    .spawn(|| bob.receive(&envelope, device, now))
                    .join()
                    .unwrap()
            })
            .map_err(|_| gone())?;
            json!({"status": "ok", "receipt": encode(&receipt)})
        } else {
            if invocation.op == FILE_PART_OP && request.get("index").is_some() {
                self.parts.fetch_add(1, Ordering::SeqCst);
            }
            bob.answer_friends_home(request, &self.alice_device).await
        };
        if self.lose_answers.load(Ordering::SeqCst) && invocation.op != "able" {
            return Err(gone());
        }
        Ok(answer)
    }
}

struct Homes {
    _temp: tempfile::TempDir,
    pair: DirectPeerPair,
    way: Arc<Way>,
    alice: CollaborationDirectMessageService,
    bob: CollaborationDirectMessageService,
    registries: Vec<Arc<ProviderRegistry>>,
    now: u64,
}

/// Runs what a Home does on a thread of its own and kills it at this step on
/// its disk. `true` when it got through all its steps.
fn killed<T: Send>(steps: u32, work: impl std::future::Future<Output = T> + Send) -> (T, bool) {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let mut answer = None;
                let whole = stop_after(steps, || answer = Some(runtime.block_on(work))).is_some();
                (answer.unwrap(), whole)
            })
            .join()
            .unwrap()
    })
}

/// Whether this says yes although nothing on the disk can be made to last.
fn says_yes_unsure<T, E>(work: impl FnOnce() -> Result<T, E>) -> bool {
    let mut yes = false;
    let _ = stop_after(0, || yes = work().is_ok());
    yes
}

fn bytes_of(
    store: &DirectMessageStore,
    conversation: &str,
    whose: Whose,
    file: &DirectFile,
) -> Vec<u8> {
    (0..parts_of(file.size))
        .flat_map(|index| store.read_part(conversation, whose, file, index).unwrap())
        .collect()
}

impl Homes {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let pair = direct_peer_pair(temp.path()).await;
        let alice = pair.service_a.direct_message_service();
        let bob = pair.service_b.direct_message_service();
        let now = now_ts();
        let way = Arc::new(Way {
            alice_device: crate::crypto::encode_signing_key_did(&pair.key_a),
            bob: Mutex::new(bob.clone()),
            calls_left: AtomicU64::new(u64::MAX),
            lose_answers: AtomicBool::new(false),
            clock: AtomicU64::new(now),
            parts: AtomicU64::new(0),
            deliveries: AtomicU64::new(0),
        });
        Self {
            _temp: temp,
            pair,
            way,
            alice,
            bob,
            registries: Vec::new(),
            now,
        }
        .started()
        .await
    }

    async fn started(mut self) -> Self {
        self.starts_alice_again().await;
        self.starts_bob_again().await;
        self
    }

    async fn starts_alice_again(&mut self) {
        let registry = Arc::new(ProviderRegistry::new());
        let network = self.pair.service_a.network_profile();
        let key = self.pair.key_a.clone();
        let alice = CollaborationDirectMessageService::new(key, network, registry.clone())
            .await
            .unwrap();
        alice
            .register_verified_context_for_test(
                self.pair.store_a.clone(),
                self.pair.profile_a.clone(),
            )
            .unwrap();
        registry.set_carrier_invoker(self.way.clone()).await;
        self.alice = alice;
        self.registries.push(registry);
    }

    async fn starts_bob_again(&mut self) {
        let registry = Arc::new(ProviderRegistry::new());
        let network = self.pair.service_b.network_profile();
        let key = self.pair.key_b.clone();
        let bob = CollaborationDirectMessageService::new(key, network, registry.clone())
            .await
            .unwrap();
        bob.register_verified_context_for_test(
            self.pair.store_b.clone(),
            self.pair.profile_b.clone(),
        )
        .unwrap();
        *self.way.bob.lock().unwrap() = bob.clone();
        self.bob = bob;
        self.registries.push(registry);
    }

    fn conversation(&self) -> &str {
        &self.pair.conversation_id
    }

    fn alices_context(&self) -> DirectContext {
        let did = &self.pair.profile_a.document().profile_did;
        self.alice.context(did, self.now).unwrap()
    }

    fn alices_store(&self) -> Arc<DirectMessageStore> {
        self.alices_context().message_store
    }

    fn bobs_store(&self) -> Arc<DirectMessageStore> {
        let did = &self.pair.profile_b.document().profile_did;
        self.bob.context(did, self.now).unwrap().message_store
    }

    fn alices_chat(&self) -> FriendChat {
        let pair = &self.pair;
        self.alice
            .chat(&pair.store_a, &pair.profile_a, &pair.conversation_id)
            .unwrap()
    }

    fn bobs_chat(&self) -> FriendChat {
        let pair = &self.pair;
        self.bob
            .chat(&pair.store_b, &pair.profile_b, &pair.conversation_id)
            .unwrap()
    }

    fn at(&mut self, now: u64) {
        self.now = now;
        self.way.clock.store(now, Ordering::SeqCst);
    }

    fn photo(&self) -> DirectFile {
        let mut file = self
            .alices_chat()
            .begin_file("beach.jpg", self.now)
            .unwrap();
        file.push(&photo_bytes()).unwrap();
        file.finish().unwrap()
    }

    fn send<'a>(
        &'a self,
        context: &'a DirectContext,
        id: &'a str,
        files: &'a [String],
        retry_existing: bool,
    ) -> impl std::future::Future<Output = Result<DirectDeliveryStatus, DirectApiError>> + 'a {
        let intent = DirectSendIntent {
            request_id: id,
            conversation_id: self.conversation(),
            text: "look",
            retry_existing,
            now: self.now,
        };
        let extras = DirectExtras {
            reply_to: None,
            files,
        };
        self.alice.send_with_context(context, intent, extras)
    }

    /// Alice sends the photo while Bob's Home cannot be reached.
    async fn sends(&mut self, id: &str, photo: &DirectFile) {
        self.at(self.now + 1);
        let left = self.way.calls_left.swap(0, Ordering::SeqCst);
        let context = self.alices_context();
        let files = [photo.id.clone()];
        let sent = self.send(&context, id, &files, false).await;
        assert_eq!(sent, Ok(DirectDeliveryStatus::Pending));
        self.settles().await;
        self.way.calls_left.store(left, Ordering::SeqCst);
    }

    async fn settles(&self) {
        while self.alice.is_delivering(self.conversation()) {
            tokio::task::yield_now().await;
        }
    }

    async fn tries_again(&mut self, later: u64) {
        self.at(self.now + later);
        self.settles().await;
        self.alice.heard_from(self.conversation());
        self.alice.deliver_waiting_to_the_end(self.now).await;
    }

    fn envelope(&self, id: &str) -> Vec<u8> {
        self.alices_store()
            .sent_message(id)
            .unwrap()
            .unwrap()
            .envelope
    }

    /// Bob's Home takes in what Alice's Home sends of a photo, call by call.
    fn bobs_takes(&self, photo: &DirectFile) -> anyhow::Result<u32> {
        let (alice, bob) = (self.alices_store(), self.bobs_store());
        let conversation = self.conversation();
        let mut next = bob.take_part(conversation, photo, None, self.now)?;
        while next < parts_of(photo.size) {
            let bytes = alice.read_part(conversation, Whose::Own, photo, next)?;
            next = bob.take_part(conversation, photo, Some((next, &bytes)), self.now)?;
        }
        Ok(next)
    }

    fn bob_receives(&self, envelope: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.bob.receive(envelope, &self.way.alice_device, self.now)
    }

    /// Every photo that this chat shows is whole, and each message is there once.
    fn shown(&self, chat: &FriendChat) -> ChatDetails {
        let details = chat.details_of(None, 1_000, self.now).unwrap();
        let ids: BTreeSet<_> = details.messages.iter().map(|it| &it.request_id).collect();
        assert_eq!(
            ids.len(),
            details.messages.len(),
            "a message is there twice"
        );
        for message in &details.messages {
            assert_eq!(message.files.len(), 1);
            let open = chat
                .open_file(&message.message_id, &message.files[0].id)
                .expect("a shown photo opens");
            let bytes: Vec<u8> = (0..open.parts())
                .flat_map(|index| open.read(index).unwrap())
                .collect();
            assert!(bytes == photo_bytes(), "a shown photo is whole");
        }
        details
    }

    fn bobs_has(&self, id: &str) -> bool {
        let shown = self.shown(&self.bobs_chat());
        shown.messages.iter().any(|it| it.request_id == id)
    }

    fn alices_state(&self, id: &str) -> Option<MessageState> {
        let shown = self.shown(&self.alices_chat());
        let message = shown.messages.iter().find(|it| it.request_id == id);
        message.map(|it| it.state)
    }

    /// What Bob's Home holds of a photo is either not called whole, or whole.
    fn bobs_holds(&self, photo: &DirectFile) -> bool {
        let store = self.bobs_store();
        let conversation = self.conversation();
        let whole = store
            .whole_file(conversation, Whose::Friends, photo)
            .unwrap();
        if whole.is_some() {
            assert!(bytes_of(&store, conversation, Whose::Friends, photo) == photo_bytes());
        }
        whole.is_some()
    }

    /// Clears the chats, so that each step starts with room.
    fn clears(&self) {
        for chat in [self.alices_chat(), self.bobs_chat()] {
            for message in chat.details_of(None, 1_000, self.now).unwrap().messages {
                chat.delete(&message.message_id).unwrap();
            }
        }
        let conversation = self.conversation();
        for (store, whose) in [
            (self.alices_store(), Whose::Own),
            (self.bobs_store(), Whose::Friends),
        ] {
            for (id, _) in store.file_ids(conversation, whose).unwrap() {
                store.remove_file(conversation, whose, &id).unwrap();
            }
        }
    }
}

/// One of the Homes stops in good order between two calls of the way. The
/// photo arrives once and whole, and parts that Bob's Home has stay there.
#[tokio::test]
async fn a_stop_between_two_calls_of_a_photo_brings_it_once_and_whole() {
    // What Bob's Home takes, what it has, the two parts, and the message.
    for calls in 0..=5 {
        for stops_alice in [false, true] {
            let mut homes = Homes::new().await;
            let photo = homes.photo();
            homes.sends("m-1", &photo).await;
            homes.way.calls_left.store(calls, Ordering::SeqCst);
            homes.tries_again(1).await;
            let sent = homes.way.parts.load(Ordering::SeqCst);
            assert_eq!(homes.bobs_has("m-1"), calls == 5, "after {calls} calls");
            assert_eq!(homes.bobs_holds(&photo), calls >= 4, "after {calls} calls");
            let state = match calls {
                5 => MessageState::Arrived,
                _ => MessageState::Waiting,
            };
            assert_eq!(homes.alices_state("m-1"), Some(state));
            match stops_alice {
                true => homes.starts_alice_again().await,
                false => homes.starts_bob_again().await,
            }
            homes.way.calls_left.store(u64::MAX, Ordering::SeqCst);
            homes.tries_again(60).await;
            assert_eq!(homes.way.parts.load(Ordering::SeqCst), 2, "{sent} before");
            assert!(homes.bobs_has("m-1"));
            assert_eq!(homes.alices_state("m-1"), Some(MessageState::Arrived));
            homes.starts_alice_again().await;
            homes.starts_bob_again().await;
            homes.tries_again(60).await;
            assert_eq!(homes.way.deliveries.load(Ordering::SeqCst), 1);
            assert!(homes.bobs_has("m-1"));
            assert_eq!(homes.alices_state("m-1"), Some(MessageState::Arrived));
        }
    }
}

/// Bob's answers are lost. After a start of either Home the photo is sent on,
/// and Bob has it once.
#[tokio::test]
async fn a_lost_answer_about_a_photo_and_a_new_start_bring_it_once() {
    let mut homes = Homes::new().await;
    let photo = homes.photo();
    homes.sends("m-1", &photo).await;
    homes.way.lose_answers.store(true, Ordering::SeqCst);
    homes.tries_again(1).await;
    assert!(!homes.bobs_has("m-1"));
    homes.starts_bob_again().await;
    homes.starts_alice_again().await;
    homes.bobs_takes(&photo).unwrap();
    homes.tries_again(60).await;
    assert!(!homes.bobs_has("m-1"));
    homes.starts_bob_again().await;
    homes.way.lose_answers.store(false, Ordering::SeqCst);
    homes.tries_again(2 * DAY).await;
    assert!(homes.bobs_has("m-1"));
    assert_eq!(homes.way.parts.load(Ordering::SeqCst), 0);
    assert_eq!(homes.alices_state("m-1"), Some(MessageState::Arrived));
}

/// Bob's Home is killed at each step on its disk while it takes a photo and its
/// message in. What it told Alice's Home is there, no half photo is shown, and
/// when Alice's Home sends again Bob's tells it only what lasts.
#[tokio::test]
async fn a_kill_at_each_step_of_taking_a_photo_in_confirms_only_what_lasts() {
    let mut homes = Homes::new().await;
    let mut found_whole = 0;
    for steps in 0.. {
        assert!(steps < 80, "taking a photo in never ends");
        let id = format!("m-{steps}");
        let photo = homes.photo();
        homes.sends(&id, &photo).await;
        let envelope = homes.envelope(&id);
        let mut told = None;
        let mut confirmed = false;
        let whole = stop_after(steps, || {
            let (alice, bob) = (homes.alices_store(), homes.bobs_store());
            let conversation = homes.conversation();
            let mut next = None;
            loop {
                let bytes = next.map(|index| {
                    alice
                        .read_part(conversation, Whose::Own, &photo, index)
                        .unwrap()
                });
                let given = next.zip(bytes.as_deref());
                match bob.take_part(conversation, &photo, given, homes.now) {
                    Ok(answer) => told = Some(answer),
                    Err(_) => return,
                }
                if told == Some(parts_of(photo.size)) {
                    break;
                }
                next = told;
            }
            confirmed = homes.bob_receives(&envelope).is_ok();
        })
        .is_some();
        homes.starts_bob_again().await;

        let held = homes.bobs_holds(&photo);
        if let Some(told) = told {
            let store = homes.bobs_store();
            for index in 0..told {
                assert!(store.has_part(homes.conversation(), Whose::Friends, &photo.id, index));
            }
            assert!(told < parts_of(photo.size) || held, "step {steps}");
        }
        assert!(!confirmed || homes.bobs_has(&id), "step {steps}");
        if !confirmed {
            let store = homes.bobs_store();
            let conversation = homes.conversation();
            let asks = || store.take_part(conversation, &photo, None, homes.now);
            assert!(
                !says_yes_unsure(asks),
                "step {steps}: told what may not last"
            );
            if held {
                found_whole += 1;
                let files = std::slice::from_ref(&photo);
                let checks = || store.check_files_are_here(conversation, files);
                assert!(
                    !says_yes_unsure(checks),
                    "step {steps}: a photo may not last"
                );
            }
            let receives = || homes.bob_receives(&envelope);
            assert!(!says_yes_unsure(receives), "step {steps}: confirmed");
        }
        homes.tries_again(60).await;
        assert!(homes.bobs_has(&id), "step {steps}");
        assert_eq!(homes.alices_state(&id), Some(MessageState::Arrived));
        homes.clears();
        if whole {
            assert!(confirmed);
            assert!(steps >= 24, "confirmed after {steps} steps on the disk");
            break;
        }
    }
    assert!(found_whole > 0);
}

/// A part that Bob's Home found again is told to Alice's Home only once it
/// lasts, also when Bob's Home writes the next part in the same call.
#[tokio::test]
async fn each_answer_about_a_part_waits_for_its_folders() {
    let mut homes = Homes::new().await;
    let photo = homes.photo();
    let store = homes.bobs_store();
    let conversation = homes.conversation().to_string();
    let mut answer = Ok(0);
    // The note that the photo began is written, and its folders are new.
    let asks = || answer = store.take_part(&conversation, &photo, None, homes.now);
    assert!(stop_after(4, asks).is_none());
    assert!(answer.is_err(), "told before its folders last");
    homes.starts_bob_again().await;
    let store = homes.bobs_store();
    let first = &photo_bytes()[..PART_BYTES];
    let takes = || answer = store.take_part(&conversation, &photo, Some((0, first)), homes.now);
    assert!(stop_after(4, takes).is_none());
    assert!(answer.is_err(), "told before its folders last");
    let asks = || store.take_part(&conversation, &photo, None, homes.now);
    assert!(!says_yes_unsure(asks));
    assert_eq!(asks().unwrap(), 1);
    assert_eq!(homes.bobs_takes(&photo).unwrap(), 2);
    assert!(!says_yes_unsure(asks));
}

/// A photo whose hash is wrong is gone for good before Alice's Home hears that
/// it starts again.
#[tokio::test]
async fn a_wrong_photo_is_gone_before_it_is_asked_for_again() {
    let mut homes = Homes::new().await;
    for steps in 0.. {
        assert!(steps < 40);
        let photo = homes.photo();
        let store = homes.bobs_store();
        let conversation = homes.conversation().to_string();
        let bytes = photo_bytes();
        let first = Some((0, &bytes[..PART_BYTES]));
        assert_eq!(
            store
                .take_part(&conversation, &photo, first, homes.now)
                .unwrap(),
            1
        );
        let wrong = [7u8; 9];
        let mut answer = Ok(0);
        let whole = stop_after(steps, || {
            answer = store.take_part(&conversation, &photo, Some((1, &wrong)), homes.now);
        })
        .is_some();
        homes.starts_bob_again().await;
        assert!(!homes.bobs_holds(&photo));
        if whole {
            assert_eq!(answer.unwrap(), 0);
            let folder = homes
                .bobs_store()
                .files_folder_for_test(&conversation, Whose::Friends);
            assert!(!folder.join(&photo.id).exists());
            assert!(steps > 4, "gone after {steps} steps on the disk");
            assert_eq!(homes.bobs_takes(&photo).unwrap(), 2);
            break;
        }
        assert!(answer.is_err());
        // Alice's Home asks what comes next and sends that.
        let store = homes.bobs_store();
        let mut next = store
            .take_part(&conversation, &photo, None, homes.now)
            .unwrap();
        while next < 2 {
            let part = homes
                .alices_store()
                .read_part(&conversation, Whose::Own, &photo, next)
                .unwrap();
            next = store
                .take_part(&conversation, &photo, Some((next, &part)), homes.now)
                .unwrap();
        }
        assert!(homes.bobs_holds(&photo));
        homes.clears();
    }
}

/// Alice's Home is killed at each step on its disk while it keeps a photo that
/// she chose. What it said it keeps is whole, and nothing else can be sent.
#[tokio::test]
async fn a_kill_at_each_step_of_keeping_a_photo_leaves_a_whole_one_or_none() {
    let mut homes = Homes::new().await;
    let mut left = 0;
    for steps in 0.. {
        assert!(steps < 40, "keeping a photo never ends");
        let chat = homes.alices_chat();
        let mut kept = None;
        let whole = stop_after(steps, || {
            let mut file = chat.begin_file("beach.jpg", homes.now).unwrap();
            if file.push(&photo_bytes()).is_ok() {
                kept = file.finish().ok();
            }
        })
        .is_some();
        homes.starts_alice_again().await;
        let store = homes.alices_store();
        let conversation = homes.conversation().to_string();
        assert!(homes.shown(&homes.alices_chat()).messages.is_empty());
        for (id, _) in store.file_ids(&conversation, Whose::Own).unwrap() {
            left += 1;
            if let Ok(file) = store.own_file(&conversation, &id) {
                assert!(store
                    .whole_file(&conversation, Whose::Own, &file)
                    .unwrap()
                    .is_some());
                assert!(bytes_of(&store, &conversation, Whose::Own, &file) == photo_bytes());
            } else {
                let context = homes.alices_context();
                let files = [id.clone()];
                let sent = homes.send(&context, "half", &files, false).await;
                assert_eq!(sent, Err(DirectApiError::InvalidRequest), "step {steps}");
            }
        }
        if whole {
            let photo = kept.expect("kept");
            assert!(steps >= 17, "kept after {steps} steps on the disk");
            assert_eq!(store.own_file(&conversation, &photo.id).unwrap(), photo);
            homes.sends("m-1", &photo).await;
            homes.tries_again(1).await;
            assert!(homes.bobs_has("m-1"));
            break;
        }
        assert!(kept.is_none(), "step {steps}");
        homes.clears();
    }
    assert!(left > 0, "a kill leaves what was written");

    // A stop in good order while the photo comes in leaves nothing.
    let mut file = homes
        .alices_chat()
        .begin_file("beach.jpg", homes.now)
        .unwrap();
    file.push(&photo_bytes()).unwrap();
    let id = file.id.clone();
    drop(file);
    homes.starts_alice_again().await;
    let store = homes.alices_store();
    assert!(store.own_file(homes.conversation(), &id).is_err());
}

/// Alice's Home is killed at each step on its disk while she sends a photo.
/// Either the photo goes out by itself, or she sends it again. It arrives once.
#[tokio::test]
async fn a_kill_at_each_step_of_sending_a_photo_brings_it_once() {
    let mut homes = Homes::new().await;
    let mut stored_unsaid = 0;
    for steps in 0.. {
        assert!(steps < 40, "sending a photo never ends");
        let id = format!("m-{steps}");
        let photo = homes.photo();
        let files = [photo.id.clone()];
        homes.at(homes.now + 1);
        homes.way.calls_left.store(0, Ordering::SeqCst);
        let context = homes.alices_context();
        let (sent, whole) = killed(steps, homes.send(&context, &id, &files, false));
        homes.starts_alice_again().await;
        let state = homes.alices_state(&id);
        if sent.is_ok() {
            assert_eq!(state, Some(MessageState::Waiting), "step {steps}");
        } else if state.is_some() {
            stored_unsaid += 1;
        }
        let context = homes.alices_context();
        let again = || {
            homes
                .send(&context, &id, &files, false)
                .now_or_never()
                .unwrap()
        };
        assert!(
            !says_yes_unsure(again),
            "step {steps}: sent what may not last"
        );
        if state.is_some() {
            let retry = || homes.send(&context, &id, &[], true).now_or_never().unwrap();
            assert!(!says_yes_unsure(retry), "step {steps}: tried again");
        } else {
            assert_eq!(again(), Ok(DirectDeliveryStatus::Pending));
        }
        homes.settles().await;
        homes.starts_alice_again().await;
        homes.way.calls_left.store(u64::MAX, Ordering::SeqCst);
        homes.tries_again(60).await;
        assert!(homes.bobs_has(&id), "step {steps}");
        assert_eq!(homes.alices_state(&id), Some(MessageState::Arrived));
        homes.clears();
        if whole {
            assert_eq!(sent, Ok(DirectDeliveryStatus::Pending));
            break;
        }
    }
    assert!(stored_unsaid > 0);
}

/// The photo that Alice sends is on her disk for good before Home says that it
/// waits, also when the message is tried again without naming the photo.
#[tokio::test]
async fn a_photo_that_waits_is_on_the_senders_disk_before_home_says_so() {
    let mut homes = Homes::new().await;
    let photo = homes.photo();
    let files = [photo.id.clone()];
    let store = homes.alices_store();
    let conversation = homes.conversation().to_string();
    homes.way.calls_left.store(0, Ordering::SeqCst);
    let context = homes.alices_context();
    let unsure = || store.confirm_own_files(&conversation, std::slice::from_ref(&photo));
    assert!(!says_yes_unsure(unsure));

    let sent = homes.send(&context, "m-1", &files, false).await;
    assert_eq!(sent, Ok(DirectDeliveryStatus::Pending));
    homes.settles().await;
    homes.starts_alice_again().await;
    // An order that was found again lasts before the message is stored.
    let store = homes.alices_store();
    let order = store.notes().unwrap().waiting[0].clone();
    assert!(!says_yes_unsure(|| store.note_waiting(order)));

    // A try again confirms the message, the photo and the order. After a day,
    // when the envelope ran out, it confirms the message and the photo.
    for (later, wanted) in [(0, 3), (2 * DAY, 2)] {
        homes.at(homes.now + later);
        let context = homes.alices_context();
        for steps in 0.. {
            let mut answer = Ok(DirectDeliveryStatus::Pending);
            let whole = stop_after(steps, || {
                answer = homes
                    .send(&context, "m-1", &[], true)
                    .now_or_never()
                    .unwrap()
            });
            if whole.is_some() {
                assert_eq!(answer, Ok(DirectDeliveryStatus::Pending));
                assert_eq!(steps, wanted, "the photo may not last");
                break;
            }
            assert!(answer.is_err(), "step {steps}");
        }
        homes.settles().await;
    }
    homes.way.calls_left.store(u64::MAX, Ordering::SeqCst);
    homes.tries_again(1).await;
    assert!(homes.bobs_has("m-1"));
}

/// Alice's Home is killed at each step on its disk while it delivers a photo.
/// After the next start Bob has it once, and Alice sees that it arrived.
#[tokio::test]
async fn a_kill_at_each_step_of_delivering_a_photo_brings_it_once() {
    let mut homes = Homes::new().await;
    for steps in 0.. {
        assert!(steps < 60, "delivering a photo never ends");
        let id = format!("m-{steps}");
        let photo = homes.photo();
        homes.sends(&id, &photo).await;
        homes.at(homes.now + 1);
        let before = homes.way.parts.load(Ordering::SeqCst);
        homes.alice.heard_from(homes.conversation());
        let ((), whole) = killed(steps, homes.alice.deliver_waiting_to_the_end(homes.now));
        if steps == 0 {
            let sent = homes.way.parts.load(Ordering::SeqCst) - before;
            assert_eq!(sent, 0, "a photo went out before it lasts here");
        }
        homes.starts_alice_again().await;
        homes.starts_bob_again().await;
        let state = homes.alices_state(&id);
        if state == Some(MessageState::Arrived) {
            assert!(homes.bobs_has(&id));
        } else {
            assert_eq!(state, Some(MessageState::Waiting), "step {steps}");
        }
        homes.tries_again(60).await;
        assert!(homes.bobs_has(&id), "step {steps}");
        assert_eq!(homes.alices_state(&id), Some(MessageState::Arrived));
        assert!(homes.alices_store().notes().unwrap().waiting.is_empty());
        homes.clears();
        if whole {
            assert!(steps >= 9, "delivered after {steps} steps on the disk");
            break;
        }
    }
}

/// A photo of a message that Bob deleted is answered only once the note of the
/// deletion lasts.
#[tokio::test]
async fn a_photo_of_a_deleted_message_is_answered_once_that_lasts() {
    let mut homes = Homes::new().await;
    let photo = homes.photo();
    homes.sends("m-1", &photo).await;
    homes.bobs_takes(&photo).unwrap();
    homes.bob_receives(&homes.envelope("m-1")).unwrap();
    let chat = homes.bobs_chat();
    let message = chat.details(None, homes.now).unwrap().messages[0].clone();
    chat.delete(&message.message_id).unwrap();
    homes.starts_bob_again().await;
    let store = homes.bobs_store();
    let conversation = homes.conversation();
    let asks = || store.keep_part(conversation, "m-1", &photo, None, homes.now);
    assert!(!says_yes_unsure(asks));
    assert_eq!(asks().unwrap(), 2);
    let part = FilePart {
        op: FILE_PART_OP.to_string(),
        to: homes.pair.profile_b.document().profile_did.clone(),
        from: homes.pair.profile_a.document().profile_did.clone(),
        message: "m-1".to_string(),
        file: photo.clone(),
        index: None,
        bytes: String::new(),
    };
    let answer = homes
        .bob
        .answer_friends_home(json!(part), &homes.way.alice_device)
        .await;
    assert_eq!(answer["next"], 2);
    // Another photo under that name belongs to a message that nobody deleted.
    let other = homes.photo();
    let next = store.keep_part(conversation, "m-1", &other, None, homes.now);
    assert_eq!(next.unwrap(), 0);
    homes.tries_again(60).await;
    assert!(!homes.bobs_has("m-1"));
    assert_eq!(homes.alices_state("m-1"), Some(MessageState::Arrived));

    // That message comes, with its photo, and gets its receipt only then.
    let content = DirectMessageContent {
        request_id: "m-1".into(),
        files: vec![other.clone()],
        ..DirectMessageContent::default()
    };
    let bob = &homes.pair.profile_b.document().profile_did;
    let network = homes.pair.service_a.network_profile();
    let (key, profile) = (&homes.pair.key_a, &homes.pair.profile_a);
    let chat = (homes.conversation(), bob.as_str());
    let envelope = prepare_direct_content(key, &network, profile, chat, &content, homes.now);
    let envelope = envelope.unwrap();
    assert!(homes.bob_receives(&envelope).is_err());
    let (alices, bobs) = (homes.alices_store(), homes.bobs_store());
    for index in 0..parts_of(other.size) {
        let bytes = alices.read_part(homes.conversation(), Whose::Own, &other, index);
        let part = Some((index, &bytes.unwrap()[..]));
        let next = bobs.keep_part(homes.conversation(), "m-1", &other, part, homes.now);
        assert_eq!(next.unwrap(), index + 1);
    }
    homes.bob_receives(&envelope).unwrap();
    assert!(homes.bobs_has("m-1"));
}

/// Removing a photo takes away the note that it is whole first. A note that an
/// older Home left beside missing parts shows no half photo.
#[tokio::test]
async fn a_photo_with_a_missing_part_is_not_shown_and_comes_again() {
    let mut homes = Homes::new().await;
    let photo = homes.photo();
    homes.sends("m-1", &photo).await;
    homes.bobs_takes(&photo).unwrap();
    let store = homes.bobs_store();
    let conversation = homes.conversation().to_string();
    let folder = store
        .files_folder_for_test(&conversation, Whose::Friends)
        .join(&photo.id);
    std::fs::remove_file(folder.join(part_name(0))).unwrap();
    homes.starts_bob_again().await;
    assert!(!homes.bobs_holds(&photo));
    assert!(homes.bob_receives(&homes.envelope("m-1")).is_err());
    homes.tries_again(1).await;
    assert!(homes.bobs_has("m-1"));

    let own = homes.photo();
    let alice = homes.alices_store();
    let folder = alice
        .files_folder_for_test(&conversation, Whose::Own)
        .join(&own.id);
    std::fs::remove_file(folder.join(WHOLE)).unwrap();
    assert!(alice.own_file(&conversation, &own.id).is_err());

    for steps in 0.. {
        assert!(steps < 10);
        let other = homes.photo();
        homes.bobs_takes(&other).unwrap();
        let store = homes.bobs_store();
        let whole = stop_after(steps, || {
            store.remove_file(&conversation, Whose::Friends, &other.id)
        });
        homes.bobs_holds(&other);
        let folder = store
            .files_folder_for_test(&conversation, Whose::Friends)
            .join(&other.id);
        if folder.join(WHOLE).exists() {
            assert!(folder.join(part_name(0)).exists() && folder.join(part_name(1)).exists());
        }
        if let Some(removed) = whole {
            removed.unwrap();
            assert!(!folder.exists());
            assert!(steps >= 2);
            break;
        }
        store
            .remove_file(&conversation, Whose::Friends, &other.id)
            .unwrap();
    }
}
