//! Two Homes, each with nothing but its folder from one start to the next. The
//! way between them can be shut, and an answer can be lost on it.

use super::super::tests::{closes, may_read, tears};
use super::*;
use crate::collaboration_discovery::CollaborationContactDecision::Accepted;
use crate::did_route_resolver::tests::contacts::{crossed_pair, Home};
use elastos_common::durable_file::stop_after;
use elastos_runtime::provider::ProviderCarrierInvoker;

#[derive(Clone, Copy, Default, PartialEq)]
enum Way {
    #[default]
    Open,
    Shut,
    /// The call arrives, and its answer does not.
    AnswerIsLost,
    /// The other Home says no.
    SaysNo,
}

/// The way out of one Home.
#[derive(Default)]
struct Out {
    way: Mutex<Way>,
    to: Mutex<Option<CollaborationDirectMessageService>>,
    device: String,
    /// The call and the message of each that left this Home.
    said: Mutex<Vec<String>>,
    /// What happens at home while the next call is on its way.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait::async_trait]
impl ProviderCarrierInvoker for Out {
    async fn invoke_carrier_provider(
        &self,
        _route: &ProviderCarrierRoute,
        _invocation: &ProviderInvocation,
        mut request: Value,
    ) -> Result<Value, ProviderError> {
        // As the other Home's own entrance does.
        request
            .as_object_mut()
            .unwrap()
            .remove("_runtime_invocation");
        let way = *self.way.lock().unwrap();
        if way == Way::Shut {
            return Err(ProviderError::Unavailable("no connection".into()));
        }
        let word = |field: &str| request[field].as_str().unwrap().to_string();
        let call = format!("{} {}", word("op"), word("message_id"));
        self.said.lock().unwrap().push(call);
        if let Some(meanwhile) = self.meanwhile.lock().unwrap().take() {
            meanwhile();
        }
        if way == Way::SaysNo {
            return Ok(refused(NOT_ACCEPTED));
        }
        let to = self.to.lock().unwrap().clone().expect("somebody there");
        let answer = match word("op").as_str() {
            APP_DELIVER_OP => to.receive_app_message(request, &self.device),
            APP_READ_OP => to.receive_app_read(request, &self.device),
            APP_SHOWN_OP => to.receive_app_shown(request, &self.device),
            other => panic!("nobody calls {other}"),
        };
        match way {
            Way::AnswerIsLost => Err(ProviderError::Provider(
                "the invocation failed: no answer".into(),
            )),
            _ => Ok(answer),
        }
    }
}

/// One Home from one start to the next.
struct Running<'a> {
    home: &'a Home,
    registry: Arc<ProviderRegistry>,
    direct: CollaborationDirectMessageService,
    out: Arc<Out>,
}

async fn started(home: &Home) -> Running<'_> {
    let before = home.service.direct_message_service();
    let registry = Arc::new(ProviderRegistry::new());
    let out = Arc::new(Out {
        device: home.store.local_device_did().to_string(),
        ..Out::default()
    });
    registry.set_carrier_invoker(out.clone()).await;
    let direct = CollaborationDirectMessageService::new(
        home.identity.device_key.clone(),
        before.inner.network.clone(),
        registry.clone(),
    )
    .await
    .unwrap();
    direct
        .register_verified_context_for_test(home.store.clone(), home.identity.profile.clone())
        .unwrap();
    Running {
        home,
        registry,
        direct,
        out,
    }
}

/// Alice and Bob know each other. Neither Home was started yet.
async fn friends() -> (tempfile::TempDir, Home, Home) {
    let (root, a, b) = crossed_pair().await;
    let now = now_ts();
    let asked = b
        .store
        .resendable_outgoing_profile_contact_requests(now)
        .unwrap();
    a.store
        .record_incoming_profile_contact_request(&asked[0], now)
        .unwrap();
    for request in a.store.pending_incoming_requests(now).unwrap() {
        let hash = request.request_hash();
        a.service
            .submit_contact_decision(&a.store, &a.identity.profile, hash, Accepted, now)
            .await
            .unwrap();
    }
    (root, a, b)
}

async fn both<'a>(a: &'a Home, b: &'a Home) -> (Running<'a>, Running<'a>) {
    let (alice, bob) = (started(a).await, started(b).await);
    *alice.out.to.lock().unwrap() = Some(bob.direct.clone());
    *bob.out.to.lock().unwrap() = Some(alice.direct.clone());
    (alice, bob)
}

async fn until(what: &str, mut there: impl FnMut() -> bool) {
    for _ in 0..2_000 {
        if there() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("never: {what}");
}

impl Running<'_> {
    fn is(&self, way: Way) {
        *self.out.way.lock().unwrap() = way;
    }

    async fn asks(&self, app: &str, launch: &str, call: AppCall) -> Value {
        let asker = Asker {
            person: Some(self.home.store.principal_id()),
            app,
            launch,
            since: Instant::now(),
        };
        ask(&self.registry, &asker, &call, || false).await
    }

    fn context(&self) -> DirectContext {
        let person = Some(self.home.store.principal_id());
        self.direct.context_for_principal(person).unwrap()
    }

    /// How `app` knows this contact.
    async fn knows(&self, app: &str, contact: &Home) -> Value {
        let did = contact.store.local_profile_did().to_string();
        let person = self.home.store.principal_id();
        known_as(&self.registry, person, app, Some(did)).await["data"].clone()
    }

    async fn sends(&self, app: &str, to: &Value, id: &str) -> Value {
        let message = json!({
            "message_id": id, "conversation": to["conversation"], "body": format!("words of {id}"),
            "attachments": ["localhost://WebSpaces/Photos/1.png"],
        });
        let message = serde_json::from_value(message).unwrap();
        self.asks(app, app, AppCall::Send(message)).await
    }

    /// What one launch of an app gets when it asks, without a wait.
    async fn next(&self, app: &str, launch: &str, finished: Option<u64>) -> Value {
        may_read(launch);
        let request = json!({
            "op": APP_NEXT_EVENT_OP, "principal_id": self.home.store.principal_id(),
            "app": app, "launch": launch, "body": NextEvent { finished, handles: true },
        });
        let answer = local_call(&self.registry, APP_NEXT_EVENT_OP, request);
        answer.await.unwrap()
    }

    /// Everything that is there for an app, which it is then finished with.
    async fn empties(&self, app: &str, launch: &str) -> Vec<Value> {
        let (mut all, mut finished) = (Vec::new(), None);
        loop {
            let event = self.next(app, launch, finished).await;
            if event["status"] == "empty" {
                closes(launch);
                return all;
            }
            assert_eq!(event["status"], "ok", "{event}");
            finished = event["data"]["loan"].as_u64();
            all.push(event["data"].clone());
            assert!(all.len() < 200, "an app hears the same again and again");
        }
    }

    async fn became(&self, app: &str, id: &str) -> Value {
        let answer = self.asks(app, app, AppCall::LookUp(id.into())).await;
        assert_eq!(answer["status"], "ok", "{answer}");
        answer["data"].clone()
    }

    fn state(&self, id: &str) -> Became {
        let mut inboxes = self.direct.app_inboxes();
        let outbox = &mut inboxes
            .entry(self.home.store.local_profile_did().into())
            .or_default()
            .outbox;
        outbox.open(&self.home.store).unwrap();
        let sent = outbox.sent.iter().find(|sent| sent.message_id == id);
        sent.expect("a message of this Home").became.clone()
    }

    /// Changes what this Home remembers of its way out.
    fn outbox(&self, act: impl FnOnce(&mut Outbox)) {
        let mut inboxes = self.direct.app_inboxes();
        let person = self.home.store.local_profile_did();
        act(&mut inboxes.get_mut(person).unwrap().outbox);
    }

    /// Every pause is over, and Home's own clock comes round.
    async fn tries_again(&self) {
        self.outbox(|outbox| outbox.turns.values_mut().for_each(|turn| turn.next = None));
        self.direct.deliver_app_messages(now_ts());
        self.rests().await;
    }

    /// Home's own task that looks at what waits after a right was taken back.
    async fn withdraws(&self, app: &str) {
        let home = Arc::downgrade(&self.registry);
        withdraw(home, self.home.store.principal_id(), app).await;
    }

    /// Nothing is on its way.
    async fn rests(&self) {
        until("nothing is on its way", || {
            let inboxes = self.direct.app_inboxes();
            let inbox = inboxes.get(self.home.store.local_profile_did());
            inbox.is_none_or(|inbox| inbox.outbox.turns.values().all(|turn| !turn.running))
        })
        .await;
    }
}

fn waiting() -> Value {
    json!({"state": "waiting"})
}

/// A message that Home took over is Home's. The other Home can be off, and this
/// one can start again: the message goes out once somebody is there, and is
/// taken in once, also when the answer to it was lost.
#[tokio::test]
async fn a_message_goes_out_after_a_start_and_is_there_once() {
    let (_root, a, b) = friends().await;
    let (alice, _bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    assert_eq!(to_bob["name"], "Bob");
    alice.is(Way::Shut);
    let sent = alice.sends("chat", &to_bob, "m-1").await;
    assert_eq!(sent["data"], json!({"message_id": "m-1"}));
    alice.rests().await;
    assert_eq!(alice.became("chat", "m-1").await, waiting());
    // Nobody else hears of it: not another app, and not of what is not there.
    for (app, id) in [("mail", "m-1"), ("chat", "m-2")] {
        let answer = alice.asks(app, app, AppCall::LookUp(id.into())).await;
        assert_eq!(answer["code"], "rejected", "{app} {id}");
    }

    let (alice, bob) = both(&a, &b).await;
    assert_eq!(alice.became("chat", "m-1").await, waiting());
    alice.is(Way::AnswerIsLost);
    alice.tries_again().await;
    assert_eq!(alice.became("chat", "m-1").await, waiting());
    // The next one does not overtake it.
    assert_eq!(alice.sends("chat", &to_bob, "m-2").await["status"], "ok");
    alice.rests().await;
    alice.is(Way::Open);
    alice.tries_again().await;
    for id in ["m-1", "m-2"] {
        assert_eq!(
            alice.became("chat", id).await,
            json!({"state": "delivered"})
        );
    }
    let got = bob.empties("reader", "once-reader").await;
    let ids: Vec<_> = got.iter().map(|event| &event["message_id"]).collect();
    assert_eq!(ids, ["m-1", "m-2"]);
    assert_eq!(got[0]["body"], "words of m-1");

    // The app hears of it, also after a start, until it is finished with it.
    let first = alice.next("chat", "once-1", None).await;
    assert_eq!(first["data"]["kind"], "changed");
    assert_eq!(first["data"]["state"], "delivered");
    closes("once-1");
    let (alice, _bob) = both(&a, &b).await;
    let news = alice.empties("chat", "once-2").await;
    let news: Vec<_> = news.iter().map(|event| &event["message_id"]).collect();
    assert_eq!(news, ["m-1", "m-2"]);
    let (alice, _bob) = both(&a, &b).await;
    assert!(alice.empties("chat", "once-3").await.is_empty());
    assert!(alice.empties("mail", "once-4").await.is_empty());
    // Its words are not kept any longer than they are needed.
    alice.outbox(|outbox| {
        let mut all = outbox.sent.iter();
        assert!(all.all(|sent| sent.body.is_empty() && sent.attachments.is_empty()));
    });
}

/// What an app learns about a person is a name and a word that is another one
/// in every app. The word finds the person again after a start, for as long as
/// they are a contact.
#[tokio::test]
async fn an_app_knows_a_person_by_a_word_that_outlives_a_start_and_says_nobodys_name() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    alice.sends("chat", &to_bob, "m-1").await;
    alice.rests().await;
    let got = bob.next("reader", "word-1", None).await;
    let identity = [&a, &b].map(|home| {
        let store = &home.store;
        [store.local_profile_did(), store.local_device_did()].map(str::to_string)
    });
    for said in [&got, &to_bob] {
        let said = said.to_string();
        assert!(!said.contains("did:"), "{said}");
        for word in identity.iter().flatten() {
            assert!(
                !said.contains(word.trim_start_matches("did:key:")),
                "{said}"
            );
        }
    }
    let alices = json!({"conversation": got["data"]["from"], "name": got["data"]["name"]});
    assert_eq!(alices["name"], "Alice");
    closes("word-1");

    // It is the same after a start, and an answer goes to her.
    let (alice, bob) = both(&a, &b).await;
    let word = alices["conversation"].as_str().unwrap().to_string();
    let again = bob
        .asks("reader", "word-2", AppCall::Again(word.clone()))
        .await;
    assert_eq!(again["data"], alices);
    assert_eq!(bob.knows("reader", &a).await, alices);
    assert_eq!(
        bob.sends("reader", &again["data"], "m-2").await["status"],
        "ok"
    );
    bob.rests().await;
    let answer = alice.empties("chat", "word-3").await;
    let answer = answer.iter().find(|event| event["kind"] == "received");
    assert_eq!(answer.unwrap()["from"], to_bob["conversation"]);

    // In another app it means nobody, and that app has a word of its own.
    let other = bob
        .asks("other", "word-4", AppCall::Again(word.clone()))
        .await;
    assert_eq!(other["code"], "rejected");
    let others = bob.knows("other", &a).await;
    assert_ne!(others["conversation"], alices["conversation"]);
    let theirs = bob.sends("other", &alices, "m-3").await;
    assert_eq!(theirs["code"], "rejected");
    // Nor does a person's own identity work as one.
    let did = json!({"conversation": a.store.local_profile_did()});
    assert_eq!(bob.sends("reader", &did, "m-4").await["code"], "rejected");

    // Bob removes her. The word finds nobody any more.
    let did = a.store.local_profile_did();
    b.service
        .remove_contact(&b.store, &b.identity.profile, did, now_ts() + 1)
        .await
        .unwrap();
    let gone = bob.asks("reader", "word-5", AppCall::Again(word)).await;
    assert_eq!(gone["code"], "rejected");
    assert_eq!(
        bob.sends("reader", &alices, "m-5").await["code"],
        "rejected"
    );
}

/// A message that waits ends when its person is no contact any more, or when
/// the right to send is taken back. It then never goes out.
#[tokio::test]
async fn a_message_that_waits_ends_with_the_contact_and_with_the_right() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    let for_mail = alice.knows("mail", &b).await;
    alice.is(Way::Shut);
    alice.sends("chat", &to_bob, "taken").await;
    alice.sends("mail", &for_mail, "stays").await;
    alice.rests().await;
    takes_back(&a, "chat").unwrap();
    alice.withdraws("chat").await;
    let taken = json!({"state": "failed", "why": TAKEN_BACK});
    assert_eq!(alice.became("chat", "taken").await, taken);
    assert_eq!(alice.became("mail", "stays").await, waiting());
    alice.is(Way::Open);
    alice.tries_again().await;
    let got = bob.empties("reader", "ends-1").await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["message_id"], "stays");
    let news = alice.empties("chat", "ends-2").await;
    assert_eq!((news.len(), &news[0]["why"]), (1, &json!(TAKEN_BACK)));

    alice.is(Way::Shut);
    alice.sends("chat", &to_bob, "nobody").await;
    alice.rests().await;
    let did = b.store.local_profile_did();
    a.service
        .remove_contact(&a.store, &a.identity.profile, did, now_ts() + 1)
        .await
        .unwrap();
    alice.is(Way::Open);
    alice.tries_again().await;
    let gone = json!({"state": "failed", "why": NO_CONTACT_ANY_MORE});
    assert_eq!(alice.became("chat", "nobody").await, gone);
    assert!(bob.empties("reader", "ends-3").await.is_empty());
}

/// The person takes back that `app` may send, as Home's door says it here.
fn takes_back(home: &Home, app: &str) -> anyhow::Result<()> {
    note_withdrawal(Folder::from(&*home.store), app)
}

/// A Home that refuses a message is asked again with the sender's Profile. Not
/// when the right to send was taken back meanwhile. What else waits for the same
/// person goes on.
#[tokio::test]
async fn what_is_taken_back_while_it_is_on_its_way_is_not_sent_again() {
    let (_root, a, b) = friends().await;
    let config = a.store.data_root().join("config.toml");
    std::fs::write(config, "elastos_numbers = \"here\"").unwrap();
    let (alice, _bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    let for_mail = alice.knows("mail", &b).await;
    alice.is(Way::SaysNo);
    // Without that it is asked twice.
    alice.sends("mail", &for_mail, "refused").await;
    alice.rests().await;
    let said = || std::mem::take(&mut *alice.out.said.lock().unwrap());
    assert_eq!(said(), ["app_deliver refused", "app_deliver refused"]);
    takes_back(&a, "mail").unwrap();
    alice.withdraws("mail").await;

    let (direct, whose) = (alice.direct.clone(), alice.context());
    let ends_it = move || {
        let ends = |outbox: &mut Outbox, person: &CollaborationContactStore| {
            outbox.withdraw(person, "chat", TAKEN_BACK)
        };
        direct.with_outbox(&whose, ends).unwrap();
    };
    *alice.out.meanwhile.lock().unwrap() = Some(Box::new(ends_it));
    alice.sends("chat", &to_bob, "taken").await;
    alice.sends("mail", &for_mail, "next").await;
    alice.rests().await;
    let said = said();
    assert_eq!(said[0], "app_deliver taken");
    assert!(
        said[1..].iter().all(|it| it == "app_deliver next"),
        "{said:?}"
    );
    assert!(said.len() > 1, "the next one did not wait for a pause");

    // It was picked, and has not left yet.
    alice.is(Way::Shut);
    alice.sends("chat", &to_bob, "picked").await;
    alice.rests().await;
    let mut picked = None;
    alice.outbox(|outbox| picked = outbox.sent.last().cloned());
    takes_back(&a, "chat").unwrap();
    alice.withdraws("chat").await;
    alice.is(Way::Open);
    alice.out.said.lock().unwrap().clear();
    let gone = alice
        .direct
        .bring_one(&alice.context(), picked.unwrap())
        .await;
    assert!(gone.is_err());
    assert!(alice.out.said.lock().unwrap().is_empty());
}

/// Home ends before it could look at what waits. What the person took back
/// stays taken back. What the app sends later, with a new right, goes out.
#[tokio::test]
async fn what_a_person_took_back_does_not_go_out_after_a_start() {
    let (_root, a, b) = friends().await;
    let (alice, _bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    let for_mail = alice.knows("mail", &b).await;
    alice.is(Way::Shut);
    alice.sends("chat", &to_bob, "taken").await;
    alice.sends("mail", &for_mail, "stays").await;
    alice.rests().await;
    takes_back(&a, "chat").unwrap();

    let (alice, bob) = both(&a, &b).await;
    alice.direct.deliver_app_messages(now_ts());
    alice.rests().await;
    let got = bob.empties("reader", "back-1").await;
    let ids: Vec<_> = got.iter().map(|event| &event["message_id"]).collect();
    assert_eq!(ids, ["stays"]);
    let taken = json!({"state": "failed", "why": TAKEN_BACK});
    assert_eq!(alice.became("chat", "taken").await, taken);
    alice.sends("chat", &to_bob, "again").await;
    alice.rests().await;
    let delivered = json!({"state": "delivered"});
    assert_eq!(alice.became("chat", "again").await, delivered);
}

/// Nobody can read who may not send any more. Then nothing goes out, and all
/// that may go out does so once it can be read.
#[tokio::test]
async fn nothing_goes_out_while_nobody_knows_who_may_send() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let for_mail = alice.knows("mail", &b).await;
    alice.is(Way::Shut);
    alice.sends("mail", &for_mail, "stays").await;
    alice.rests().await;
    let file = file_of(&a, "Messages/app-withdrawn.json");
    assert!(file.parent().unwrap().is_dir(), "{file:?}");
    std::fs::write(&file, "torn").unwrap();
    alice.is(Way::Open);
    alice.tries_again().await;
    // Also when it was on its way to him just then.
    let bobs = b.store.local_profile_did();
    alice.outbox(|outbox| outbox.turns.entry(bobs.into()).or_default().running = true);
    alice.direct.deliver_to(&alice.context(), bobs).await;
    assert!(alice.out.said.lock().unwrap().is_empty());
    std::fs::remove_file(&file).unwrap();
    alice.tries_again().await;
    assert_eq!(bob.empties("reader", "torn-1").await.len(), 1);
}

/// Home stops at each step of the disk while it ends what waits. Once the
/// person heard that the right is gone, nothing goes out any more. And a disk
/// that did not take it is no "done".
#[tokio::test]
async fn a_stop_at_any_step_sends_nothing_that_was_taken_back() {
    let (_root, a, b) = friends().await;
    for steps in 0.. {
        let (alice, _bob) = both(&a, &b).await;
        let to_bob = alice.knows("chat", &b).await;
        alice.is(Way::Shut);
        alice.sends("chat", &to_bob, &format!("t-{steps}")).await;
        alice.rests().await;
        let context = alice.context();
        let (mut heard, mut done) = (false, false);
        let whole = stop_after(steps, || {
            heard = takes_back(&a, "chat").is_ok();
            let asked = Asked::Withdraw;
            done = alice
                .direct
                .answer_asked(&context, ("chat", "chat"), asked)
                .is_ok();
        })
        .is_some();

        let (alice, bob) = both(&a, &b).await;
        alice.direct.deliver_app_messages(now_ts());
        alice.rests().await;
        let got = bob.empties("reader", &format!("back-{steps}")).await;
        if heard || done {
            assert!(got.is_empty(), "step {steps}: {got:?}");
        }
        if whole {
            assert!(heard && done && steps >= 4, "{steps} steps on the disk");
            break;
        }
    }
}

/// The disk takes a withdrawal in part or not at all, and Home looks for what
/// waits only when the app has a new right and has sent again. The old message
/// ends, the new one does not, also after a start.
#[tokio::test]
async fn a_late_withdrawal_ends_nothing_that_was_sent_with_a_new_right() {
    let (_root, a, b) = friends().await;
    let taken = json!({"state": "failed", "why": TAKEN_BACK});
    for steps in 0.. {
        let (alice, _bob) = both(&a, &b).await;
        let to_bob = alice.knows("chat", &b).await;
        alice.is(Way::Shut);
        let (old, new) = (format!("old-{steps}"), format!("new-{steps}"));
        alice.sends("chat", &to_bob, &old).await;
        alice.rests().await;
        let noted = stop_after(steps, || takes_back(&a, "chat"));

        assert_eq!(alice.sends("chat", &to_bob, &new).await["status"], "ok");
        alice.rests().await;
        alice.withdraws("chat").await;
        assert_eq!(alice.became("chat", &old).await, taken, "step {steps}");
        assert_eq!(alice.became("chat", &new).await, waiting(), "step {steps}");

        let (alice, _bob) = both(&a, &b).await;
        assert_eq!(alice.became("chat", &old).await, taken, "step {steps}");
        assert_eq!(alice.became("chat", &new).await, waiting(), "step {steps}");
        if let Some(noted) = noted {
            noted.unwrap();
            assert!(steps >= 4, "{steps} steps on the disk");
            break;
        }
    }
}

/// The disk fails at one step while Home ends what was taken back, and works
/// again at once. As long as the withdrawal stands there, Home takes no message
/// over that it would end as well.
#[tokio::test]
async fn home_takes_nothing_over_that_an_old_withdrawal_would_end() {
    let (_root, a, b) = friends().await;
    let mut refused = 0;
    for steps in 0.. {
        let (alice, _bob) = both(&a, &b).await;
        let to_bob = alice.knows("chat", &b).await;
        alice.is(Way::Shut);
        alice.sends("chat", &to_bob, &format!("old-{steps}")).await;
        alice.rests().await;
        takes_back(&a, "chat").unwrap();
        let new = format!("new-{steps}");
        let (mut whole, mut said) = (false, None);
        // As `with_outbox` does it.
        alice.outbox(|outbox| {
            let mut sent = outbox.sent.last().unwrap().clone();
            sent.message_id = new.clone();
            let mut opened = false;
            let open = || opened = outbox.open(&a.store).is_ok();
            whole = stop_after(steps, open).is_some();
            if opened {
                outbox.save(&a.store);
                said = Some(outbox.accept(&a.store, sent));
            }
        });
        alice.withdraws("chat").await;
        match said {
            Some(Ok(())) => assert_eq!(alice.became("chat", &new).await, waiting(), "{steps}"),
            Some(Err(why)) => {
                assert_eq!(why, NOT_KEPT_HERE);
                refused += 1;
            }
            None => {}
        }
        if whole {
            assert_eq!(said, Some(Ok(())));
            break;
        }
    }
    assert!(refused > 0);
}

/// Home keeps the end of so many messages of each app. One that sends a lot
/// takes nothing from another, which may not have heard of its own yet.
#[tokio::test]
async fn an_app_that_sends_a_lot_takes_no_answer_from_another() {
    let (_root, a, b) = friends().await;
    let (alice, _bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    let for_mail = alice.knows("mail", &b).await;
    alice.sends("chat", &to_bob, "one").await;
    alice.sends("mail", &for_mail, "first").await;
    alice.rests().await;
    alice.outbox(|outbox| {
        let first = outbox.sent.iter().find(|sent| sent.message_id == "first");
        let first = first.unwrap().clone();
        let more = (1..=MOST_ENDED).map(|number| Sent {
            message_id: format!("more-{number}"),
            ..first.clone()
        });
        outbox.sent.extend(more);
        outbox.save(&a.store);
    });
    let delivered = json!({"state": "delivered"});
    assert_eq!(alice.became("chat", "one").await, delivered);
    assert_eq!(alice.empties("chat", "lot-1").await.len(), 1);
    assert_eq!(alice.became("mail", "more-1").await, delivered);
    // The oldest is forgotten, and Home does not say that it never was.
    let first = alice.asks("mail", "mail", AppCall::LookUp("first".into()));
    let first = first.await;
    assert_eq!(first["code"], "rejected");
    let words = first["message"].as_str().unwrap();
    assert!(words.ends_with("or not any more"), "{words}");
}

/// "Shown" is a word of its own. Only an app that has or had the message can say
/// it, only the Home that the message went to is believed, and an app that is
/// finished with a message has not said it.
#[tokio::test]
async fn shown_is_said_by_the_app_that_had_the_message_and_by_nobody_else() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    for id in ["m-1", "m-2", "m-3"] {
        alice.sends("chat", &to_bob, id).await;
    }
    alice.rests().await;
    let first = bob.next("reader", "shown-1", None).await;
    let shown = |id: &str| AppCall::Shown(id.into());
    let not_there = bob.asks("reader", "shown-1", shown("m-2")).await;
    assert_eq!(not_there["code"], "rejected", "nobody gave it that one yet");
    let other = bob.asks("other", "shown-9", shown("m-1")).await;
    assert_eq!(other["code"], "rejected", "another app has it");
    let second = bob
        .next("reader", "shown-1", first["data"]["loan"].as_u64())
        .await;
    assert_eq!(second["data"]["message_id"], "m-2");
    closes("shown-1");
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    assert!(
        bob.out.said.lock().unwrap().is_empty(),
        "it told of it without a word"
    );
    assert_eq!(alice.state("m-1"), Became::Delivered);

    // It had the first one before this start.
    let (alice, bob) = both(&a, &b).await;
    assert_eq!(
        bob.asks("reader", "shown-2", shown("m-1")).await["status"],
        "ok"
    );
    until("Alice hears it", || alice.state("m-1") == Became::Shown).await;
    assert_eq!(
        bob.asks("reader", "shown-2", shown("m-1")).await["status"],
        "ok"
    );
    let news = alice.empties("chat", "shown-3").await;
    let state = |id: &str| news.iter().find(|event| event["message_id"] == id).unwrap();
    assert_eq!(state("m-1")["state"], "shown");
    assert_eq!(state("m-2")["state"], "delivered");
    assert_eq!(bob.out.said.lock().unwrap().len(), 1, "said once");

    // Somebody else's word, and a word about nothing, count for nothing.
    let notice = |from: &str, id: &str| json!({"op": APP_SHOWN_OP, "to": a.store.local_profile_did(), "from": from, "message_id": id});
    let (bobs, device) = (b.store.local_profile_did(), b.store.local_device_did());
    let stranger = elastos_identity::derive_did(&[7; 32]).1;
    for (notice, device) in [
        (notice(bobs, "m-2"), stranger.as_str()),
        (notice(&stranger, "m-2"), stranger.as_str()),
        (notice(bobs, "m-9"), device),
    ] {
        let answer = alice.direct.receive_app_shown(notice, device);
        assert_eq!(answer, refused(NOT_ACCEPTED));
    }
    // An older Home says `read`. That proves that the message is there.
    let read = |id: &str| json!({"op": APP_READ_OP, "to": a.store.local_profile_did(), "from": bobs, "message_id": id});
    for id in ["m-2", "m-1"] {
        let answer = alice.direct.receive_app_read(read(id), device);
        assert_eq!(answer["status"], "ok");
    }
    assert_eq!(alice.state("m-2"), Became::Delivered);
    // Nothing takes a proof back.
    assert_eq!(alice.state("m-1"), Became::Shown);
    takes_back(&a, "chat").unwrap();
    alice.withdraws("chat").await;
    assert_eq!(alice.state("m-1"), Became::Shown);
}

/// Alice's Home stops at each step of taking a message over. If it said yes,
/// the message goes out after the next start. If it said no, it never does.
#[tokio::test]
async fn a_stop_at_any_step_leaves_a_message_as_its_app_heard() {
    let (_root, a, b) = friends().await;
    for steps in 0.. {
        let (alice, _bob) = both(&a, &b).await;
        let to_bob = alice.knows("chat", &b).await;
        alice.is(Way::Shut);
        let id = format!("m-{steps}");
        let message = json!({
            "message_id": id, "conversation": to_bob["conversation"], "body": "", "attachments": [],
        });
        let context = alice
            .direct
            .context_for_principal(Some(a.store.principal_id()));
        let (context, mut heard) = (context.unwrap(), None);
        let whole = stop_after(steps, || {
            let message: AppMessage = serde_json::from_value(message).unwrap();
            let word = to_bob["conversation"].as_str().unwrap();
            heard = Some(alice.direct.take_over(&context, "chat", word, message));
        })
        .is_some();
        alice.rests().await;

        let (alice, bob) = both(&a, &b).await;
        alice.direct.deliver_app_messages(now_ts());
        alice.rests().await;
        let got = bob.empties("reader", &format!("steps-{steps}")).await;
        match heard.unwrap() {
            Ok(heard) => assert_eq!((heard, got.len()), (id, 1), "step {steps}"),
            Err(refusal) if refusal["code"] == "timeout" => {
                assert_eq!(refusal["message"], id);
                assert!(got.len() <= 1);
            }
            Err(refusal) => {
                assert_eq!(refusal["code"], "busy", "step {steps}");
                assert!(got.is_empty(), "step {steps}: {got:?}");
            }
        }
        if whole {
            assert!(steps >= 4, "a yes after {steps} steps on the disk");
            break;
        }
    }
}

/// Seven days are over by the clock, and a clock can be wrong: Home gives up
/// only after it has tried this often since its start. Until then, and for a
/// message from "tomorrow", the message waits.
#[tokio::test]
async fn a_message_runs_out_by_its_age_and_never_by_the_clock_alone() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    alice.is(Way::Shut);
    for id in ["old", "new"] {
        alice.sends("chat", &to_bob, id).await;
    }
    alice.rests().await;
    alice.outbox(|outbox| {
        outbox.turns.clear();
        outbox.sent[0].accepted_at = now_ts() - KEPT_FOR;
        outbox.sent[1].accepted_at = now_ts() + KEPT_FOR;
    });
    for tries in 1..TRIES_BEFORE_THE_END {
        alice.tries_again().await;
        assert_eq!(alice.state("old"), Became::Waiting, "after {tries}");
    }
    alice.tries_again().await;
    assert_eq!(alice.state("old"), Became::Expired);
    assert_eq!(alice.state("new"), Became::Waiting);
    let news = alice.empties("chat", "age-1").await;
    assert_eq!((news.len(), &news[0]["state"]), (1, &json!("expired")));
    alice.is(Way::Open);
    alice.tries_again().await;
    assert_eq!(bob.empties("reader", "age-2").await.len(), 1);
}

/// There is an end to what waits, and an app hears so before it loses a word.
/// A message is known by its ID here, too.
#[tokio::test]
async fn what_home_has_no_place_for_it_does_not_take() {
    let (_root, a, b) = friends().await;
    let (alice, _bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    alice.is(Way::Shut);
    for id in 0..MOST_WAITING {
        let sent = alice.sends("chat", &to_bob, &format!("n-{id}")).await;
        assert_eq!(sent["status"], "ok");
    }
    assert_eq!(alice.sends("chat", &to_bob, "more").await["code"], "busy");
    assert_eq!(
        alice.sends("chat", &to_bob, "n-0").await["code"],
        "rejected"
    );
    takes_back(&a, "chat").unwrap();
    alice.withdraws("chat").await;
    assert_eq!(alice.sends("chat", &to_bob, "more").await["status"], "ok");
}

/// Lists this app as installed, with the version before it.
fn installs(home: &Home, publisher: u8, name: &str, cid: &str, before: Option<&str>) {
    let record = crate::app_install::InstalledAppRecord {
        publisher_did: elastos_identity::derive_did(&[publisher; 32]).1,
        app_name: name.into(),
        active_cid: cid.into(),
        active_version: "0.1.0".into(),
        wit_interfaces: None,
        access: None,
        approved_asks: Vec::new(),
        previous_cid: before.map(str::to_string),
        pending_update: None,
        declined_cid: None,
        publisher_ticket: None,
        install_number: 0,
        updated_at: 1,
    };
    crate::app_install::list_app_for_test(home.store.data_root(), record).unwrap();
}

/// A new version of an app goes on with its conversations and hears what
/// became of the messages of the old one. An app of the same name by somebody
/// else knows neither.
#[tokio::test]
async fn a_new_version_of_an_app_keeps_its_conversations() {
    let (_root, a, b) = friends().await;
    let (alice, _bob) = both(&a, &b).await;
    let old = "bafybeiglubvvonx26z7fjmd3kypk5fbzlz3uyul2pwiquvbwtyjghth32q";
    let new = "bafybeiarkb5a4l26nhk57jakmkq3263o4v7gxtmfyz6jxbbrwnx76ioeg4";
    let copy = "bafybeidpljqdjz3qvs73h54x42t6w6ki2rynix4zfd4sw7ls3r6elzwqzu";
    // The old version still runs while the new one is there already.
    installs(&a, 1, "letters", new, Some(old));
    installs(&a, 2, "letters", copy, None);
    let to_bob = alice.knows(old, &b).await;
    assert_eq!(alice.sends(old, &to_bob, "m-1").await["status"], "ok");
    alice.rests().await;
    assert_eq!(alice.knows(new, &b).await, to_bob);
    assert_eq!(alice.became(new, "m-1").await["state"], "delivered");
    assert_ne!(alice.knows(copy, &b).await, to_bob);
    let theirs = alice.asks(copy, copy, AppCall::LookUp("m-1".into())).await;
    assert_eq!(theirs["code"], "rejected");
}

fn file_of(home: &Home, name: &str) -> PathBuf {
    let root = home.store.localhost_root();
    let uri = format!("{root}/.AppData/ElastOS/{name}");
    elastos_common::localhost::rooted_localhost_fs_path(home.store.data_root(), &uri).unwrap()
}

/// Home needs the conversation names, contacts and installed app list to
/// identify the sender. The person sees a warning until Home can read them,
/// and the waiting app gets the message in the same call.
#[tokio::test]
async fn a_message_comes_as_soon_as_home_can_read_who_wrote_it() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    let person = b.store.principal_id();
    let names = file_of(&b, "Messages/app-conversations.json");
    let contacts = file_of(&b, "People/profile-contact-state.json");
    let apps = b.store.data_root().join(crate::app_install::FILE);
    assert!(bob.direct.reads_app_messages(person));
    assert!(!names.exists(), "a look makes nothing");
    assert!(contacts.exists());
    for (id, file) in [("m-1", &names), ("m-2", &contacts), ("m-3", &apps)] {
        alice.sends("chat", &to_bob, id).await;
        alice.rests().await;
        let good = std::fs::read(file).ok();
        tears(file);
        let launch = format!("torn-{id}");
        may_read(&launch);
        let next = AppCall::NextEvent(NextEvent {
            finished: None,
            handles: true,
        });
        let asked = bob.asks("reader", &launch, next);
        tokio::pin!(asked);
        let early = tokio::time::timeout(Duration::from_millis(100), &mut asked).await;
        assert!(early.is_err(), "it ends the loop of the app: {early:?}");
        assert!(!bob.direct.reads_app_messages(person), "nobody hears of it");
        match good {
            Some(good) => std::fs::write(file, good).unwrap(),
            None => std::fs::remove_file(file).unwrap(),
        }
        let got = asked.await;
        assert_eq!(got["data"]["body"], format!("words of {id}"), "{got}");
        assert_eq!(got["data"]["name"], "Alice");
        assert!(bob.direct.reads_app_messages(person));
        let finished = got["data"]["loan"].as_u64();
        bob.next("reader", &launch, finished).await;
        closes(&launch);
    }
}

/// The folder came back from a copy that was made before the names. The words
/// that apps have mean nobody then, and an app hears what to do.
#[tokio::test]
async fn an_app_hears_to_ask_anew_for_a_conversation_that_is_lost() {
    let (_root, a, b) = friends().await;
    let (alice, _bob) = both(&a, &b).await;
    let mut lost = alice.knows("chat", &b).await;
    // As the secret that is gone would have made it.
    lost["conversation"] = json!("0".repeat(32));
    let word = AppCall::Again("0".repeat(32));
    for answer in [
        alice.asks("chat", "chat", word).await,
        alice.sends("chat", &lost, "m-1").await,
    ] {
        assert_eq!(answer["code"], "rejected");
        assert_eq!(answer["message"], conversations::NOT_KNOWN);
    }
    assert!(conversations::NOT_KNOWN.contains("ask the person again"));
}

/// Only what went out can have arrived. When its answer was lost, a later word
/// of the other Home is the proof, and the message is not sent again.
#[tokio::test]
async fn a_receipt_counts_only_for_a_message_that_went_out() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    let (bobs, device) = (b.store.local_profile_did(), b.store.local_device_did());
    let read = |id: &str| json!({"op": APP_READ_OP, "to": a.store.local_profile_did(), "from": bobs, "message_id": id});
    // It stands behind another one, so nobody has tried it yet.
    alice.is(Way::AnswerIsLost);
    for id in ["left", "never"] {
        alice.sends("chat", &to_bob, id).await;
    }
    alice.rests().await;
    let said = || std::mem::take(&mut *alice.out.said.lock().unwrap());
    assert!(said().iter().all(|call| call == "app_deliver left"));
    let answer = alice.direct.receive_app_read(read("never"), device);
    assert_eq!(answer, refused(NOT_ACCEPTED));
    assert_eq!(alice.state("never"), Became::Waiting);
    let mut shown = read("never");
    shown["op"] = json!(APP_SHOWN_OP);
    let answer = alice.direct.receive_app_shown(shown, device);
    assert_eq!(answer, refused(NOT_ACCEPTED));
    assert_eq!(
        alice.direct.receive_app_read(read("left"), device)["status"],
        "ok"
    );
    assert_eq!(alice.state("left"), Became::Delivered);
    alice.is(Way::Open);
    alice.tries_again().await;
    let got = bob.empties("reader", "went-out").await;
    let ids: Vec<_> = got.iter().map(|event| &event["message_id"]).collect();
    assert_eq!(ids, ["left", "never"]);
    assert_eq!(said(), ["app_deliver never"]);
}

/// Nobody can read which apps are installed. That is no word about the people
/// whom an app knows, and no message is kept for an app that nobody can name.
#[tokio::test]
async fn an_app_hears_that_nobody_can_tell_and_not_that_it_knows_nobody() {
    let (_root, a, b) = friends().await;
    let (alice, _bob) = both(&a, &b).await;
    let old = "bafybeieq3enhqpzmllaboee56f3mdipsvakh2mito6i4adpcbivbtua464";
    let new = "bafybeiatflm7mkct6gscjoxyqpmghkrh6lliin22n7k335xuib23cziq4m";
    installs(&a, 1, "letters", new, Some(old));
    let to_bob = alice.knows(old, &b).await;
    let list = crate::runtime::shared_home_bundle_and_trust_dir(a.store.data_root())
        .join(crate::app_install::FILE);
    let whole = std::fs::read(&list).unwrap();
    std::fs::write(&list, b"{").unwrap();
    let word = to_bob["conversation"].as_str().unwrap().to_string();
    let again = async || alice.asks(new, new, AppCall::Again(word.clone())).await;
    assert_eq!(again().await["code"], UNAVAILABLE.0);
    let sent = alice.sends(new, &to_bob, "m-1").await;
    assert_eq!(sent["code"], UNAVAILABLE.0);
    assert_eq!(alice.next(new, new, None).await["message"], NOT_READ);
    std::fs::write(&list, whole).unwrap();
    assert_eq!(again().await["data"], to_bob);
    assert_eq!(alice.sends(new, &to_bob, "m-1").await["status"], "ok");
}

/// What puts this contact on hold in the Home where it is called.
fn hold_in(here: &Home, contact: &Home, now: u64) -> impl FnOnce() + Send + 'static {
    use crate::collaboration_contact_store::ContactStoreWrite;
    use crate::collaboration_profile_authority::{
        export_profile_authority_bundle_for_recovery, renewed_profile_for_test,
    };
    use crate::identity_renewal::sign_renewal_step;
    use elastos_runtime::signature::{generate_keypair, SigningKey};

    let bundle = export_profile_authority_bundle_for_recovery(
        contact.store.data_root(),
        contact.store.principal_id(),
        contact.store.localhost_root(),
    )
    .unwrap()
    .unwrap();
    let seed = hex::decode(bundle["profile_signing_seed_hex"].as_str().unwrap()).unwrap();
    let current = SigningKey::from_bytes(&seed.try_into().unwrap());
    let did = contact.store.local_profile_did().to_string();
    let device = crate::crypto::encode_signing_key_did(&contact.identity.device_key);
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
        renewed_profile_for_test(&new_key, &contact.identity.profile, &steps, &device, now)
            .unwrap();
    let bytes = serde_json::to_vec(renewed.signed_envelope()).unwrap();
    let store = here.store.clone();
    move || {
        let held = store.apply_accepted_profile_chain(&[bytes], &device, now);
        assert_eq!(held.unwrap(), ContactStoreWrite::OnHold);
        let snapshot = store.snapshot().unwrap();
        assert!(snapshot.contacts().is_empty());
        assert_eq!(snapshot.on_hold().len(), 1);
    }
}

/// A contact who waits for a new key is still a contact. What an app queued
/// stays, and nothing goes to them.
#[tokio::test]
async fn a_waiting_app_message_stays_when_the_contact_is_on_hold() {
    let (_root, a, b) = friends().await;
    let (alice, bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    alice.is(Way::Shut);
    let sent = alice.sends("chat", &to_bob, "held").await;
    assert_eq!(sent["status"], "ok");
    alice.rests().await;
    alice.out.said.lock().unwrap().clear();
    hold_in(&a, &b, now_ts() + 1)();
    alice.is(Way::Open);
    alice.tries_again().await;
    assert_eq!(alice.became("chat", "held").await, waiting());
    assert!(alice.out.said.lock().unwrap().is_empty());
    alice.outbox(|outbox| {
        let held = outbox.sent.iter().find(|s| s.message_id == "held").unwrap();
        assert_eq!(held.body, "words of held");
        assert_eq!(held.attachments, ["localhost://WebSpaces/Photos/1.png"]);
    });
    assert!(bob.empties("reader", "held-1").await.is_empty());
}

/// The new key can come while a message is on its way. The second attempt, with
/// the sender's Profile, does not go out then, and the message stays.
#[tokio::test]
async fn a_hold_between_two_attempts_stops_the_second() {
    let (_root, a, b) = friends().await;
    let config = a.store.data_root().join("config.toml");
    std::fs::write(config, "elastos_numbers = \"here\"").unwrap();
    let (alice, _bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    alice.is(Way::SaysNo);
    let hold = hold_in(&a, &b, now_ts() + 1);
    *alice.out.meanwhile.lock().unwrap() = Some(Box::new(hold));
    alice.sends("chat", &to_bob, "held").await;
    alice.rests().await;
    assert_eq!(*alice.out.said.lock().unwrap(), ["app_deliver held"]);
    assert_eq!(alice.became("chat", "held").await, waiting());
}

#[path = "restart_tests.rs"]
mod restart_tests;
