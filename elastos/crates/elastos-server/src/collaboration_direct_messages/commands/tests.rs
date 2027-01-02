//! The command set in two whole Homes: their own contacts, keys and grants,
//! asked through the same call that an app's process makes.

use super::*;
use crate::app_grant_id::id_for_app;
use crate::collaboration_discovery::CollaborationContactDecision::Accepted;
use crate::did_route_resolver::tests::contacts::{crossed_pair, Home};
use crate::resource_bridge::{
    handle_component_resource_request, tests::plan_wait_bridge_for_test, BridgeContext,
};
use elastos_common::command_set::{Event, Frame, Track};
use elastos_common::AuthorityBound;
use elastos_runtime::capability::{Action, ResourceId, TokenConstraints};

/// The switch is for a whole process, and other tests run beside this one. So
/// a test about it starts itself again in a process of its own. `true` there,
/// where the switch is still off, and `false` here, once that has passed.
pub(crate) fn alone(module: &str, name: &str) -> bool {
    use elastos_common::test_process::TestCommand as _;
    const CHILD: &str = "ELASTOS_TEST_COMMAND_SET_CHILD";
    if std::env::var_os(CHILD).is_some() {
        assert!(!command_set::is_on(), "off is the default");
        return true;
    }
    let (_, module) = module.split_once("::").unwrap();
    let name = format!("{module}::{name}");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--test-threads=1", "--color", "never"])
        .env(CHILD, "1")
        .stdin(std::process::Stdio::null())
        .test_output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    let passed = output.status.success() && said.contains("1 passed;");
    assert!(passed, "{said}\n{errors}");
    false
}

pub(crate) fn in_a_runtime(test: impl std::future::Future<Output = ()>) {
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    runtime.enable_all().build().unwrap().block_on(test);
}

/// An app of one person, as Home sees it from its process.
pub(crate) struct App {
    pub(in crate::collaboration_direct_messages) context: BridgeContext,
    launch: String,
}

pub(crate) type Heard = Result<Outcome, String>;

impl App {
    pub(crate) fn open(home: &Home, launch: &str) -> Self {
        Self::of(home.store.data_root(), home.store.principal_id(), launch)
    }

    pub(in crate::collaboration_direct_messages) fn of(
        folder: &Path,
        person: &str,
        launch: &str,
    ) -> Self {
        let mut context = plan_wait_bridge_for_test(folder, person, "talk", launch);
        let any = Service::ALL.iter().flat_map(|service| {
            ["*", "self"].map(|whom| format!("elastos://{}:{whom}", service.name()))
        });
        let bound = |resource| AuthorityBound {
            resource,
            actions: None,
        };
        context.manifest_capabilities = any.map(bound).collect();
        let registry = context.provider_registry.clone();
        crate::api::home_door::open_here(folder, person, registry, (launch, launch));
        let launch = launch.to_string();
        Self { context, launch }
    }

    /// Home's own record of what the person allowed.
    fn lets(&self, resource: &str) {
        let home = self.context.data_dir.as_ref().unwrap();
        crate::api::home_door::lets_here(home, &self.launch, resource);
    }

    /// The app asks for a right, and its person says yes to the question that
    /// comes. What was asked of them, and the answer to the app.
    pub(in crate::collaboration_direct_messages) async fn asks(
        &self,
        resource: &str,
    ) -> (Option<String>, Value) {
        let request = json!({
            "type": "request_capability", "resource": resource, "action": "message",
        });
        let line = json!({"id": 1, "request": request}).to_string();
        let asking = handle_component_resource_request(&line, self.context.clone());
        let store = &self.context.pending_store;
        let mut asked = None;
        let answering = async {
            let request = loop {
                if let Some(request) = store.list_pending().await.into_iter().next() {
                    break request;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            asked = Some(request.resource.as_str().to_string());
            self.lets(request.resource.as_str());
            let token = self.context.capability_manager.grant_for_principal_did(
                request.session_id.as_str(),
                request.principal_did.clone(),
                request.resource.clone(),
                request.action,
                TokenConstraints::default(),
                None,
            );
            let session = elastos_runtime::capability::GrantDuration::Session;
            let id = request.id.as_str();
            store.grant_request(id, token, session).await.unwrap();
            std::future::pending::<()>().await
        };
        let answer = tokio::select! {
            answer = asking => answer.unwrap()["response"].take(),
            () = answering => unreachable!(),
        };
        (asked, answer)
    }

    /// What the app holds after its person said yes to this.
    pub(crate) fn grant(&self, resource: &str, action: Action) -> String {
        if action == Action::Message {
            self.lets(resource);
        }
        let token = self.context.capability_manager.grant(
            &self.context.capsule_id,
            ResourceId::new(resource),
            action,
            TokenConstraints::default(),
            None,
        );
        id_for_app(&token).unwrap()
    }

    async fn say(&self, request: Value) -> Heard {
        let line = json!({"id": 1, "request": request}).to_string();
        let answer = handle_component_resource_request(&line, self.context.clone()).await;
        let answer = &answer.unwrap()["response"];
        let result = &answer["result"];
        if answer["type"] == "resource_result" && result["status"] == "ok" {
            return Ok(serde_json::from_value(result["data"].clone()).unwrap());
        }
        let code = answer["code"].as_str().or(result["code"].as_str());
        Err(code.unwrap_or_else(|| panic!("{answer}")).to_string())
    }

    pub(in crate::collaboration_direct_messages) async fn command_with(
        &self,
        token: &str,
        right: &str,
        command: &Command,
    ) -> Heard {
        self.say(json!({
            "type": "resource_invoke", "uri": right, "operation": command.verb(),
            "body": {"command": command}, "token": token,
        }))
        .await
    }

    pub(crate) async fn command(&self, right: &str, command: Command) -> Heard {
        let token = self.grant(right, Action::Message);
        self.command_with(&token, right, &command).await
    }

    pub(crate) async fn media_with(&self, token: &str, right: &str, call: &MediaCall) -> Heard {
        self.say(json!({"type": "media", "uri": right, "call": call, "token": token}))
            .await
    }

    async fn session(&self, right: &str, command: Command) -> String {
        match self.command(right, command).await {
            Ok(Outcome::Session(session)) => session,
            other => panic!("no session: {other:?}"),
        }
    }

    pub(crate) async fn hears(&self, right: &str, finished: &mut u64) -> Event {
        let next = Command::NextEvent {
            finished: *finished,
        };
        match self.command(right, next).await {
            Ok(Outcome::Event { number, event }) => {
                *finished = number;
                event
            }
            other => panic!("no event: {other:?}"),
        }
    }
}

pub(crate) fn dial(to: &str) -> Command {
    Command::Dial {
        to: to.into(),
        camera: false,
        microphone: true,
    }
}

pub(crate) fn answered(session: &str) -> Command {
    Command::Answer {
        session: session.into(),
        camera: false,
        microphone: true,
    }
}

pub(in crate::collaboration_direct_messages) fn text(to: &str) -> Command {
    Command::Send {
        to: to.into(),
        subject: None,
        body: "Are you there?".into(),
        attachments: Vec::new(),
    }
}

/// 20 ms of sound that say where they belong.
pub(crate) fn sound(from: u8, position: u64) -> Frame {
    let bytes = (0..320).map(|at| from ^ (position as u8) ^ (at as u8));
    Frame {
        track: Track::Voice,
        position,
        bytes: bytes.collect(),
    }
}

/// Ann and Bob, each a verified contact of the other. In the pair of the
/// fixture Bob has said yes and Ann has not.
async fn two_contacts() -> (tempfile::TempDir, Home, Home) {
    let (root, a, b) = crossed_pair().await;
    ann_accepts(&a, &b, now_ts()).await;
    (root, a, b)
}

async fn ann_accepts(a: &Home, b: &Home, now: u64) {
    let asked = b.store.resendable_outgoing_profile_contact_requests(now);
    a.store
        .record_incoming_profile_contact_request(&asked.unwrap()[0], now)
        .unwrap();
    let waiting = a.store.pending_incoming_requests(now).unwrap();
    let (profile, request) = (&a.identity.profile, waiting[0].request_hash());
    a.service
        .submit_contact_decision(&a.store, profile, request, Accepted, now)
        .await
        .unwrap();
}

fn bob_receives_acceptance(a: &Home, b: &Home, now: u64) {
    let answer = &a.store.profile_contact_acceptances().unwrap()[0];
    b.store
        .record_profile_contact_decision(&answer.receipt, &answer.recipient_profile, now)
        .unwrap();
}

#[tokio::test]
async fn a_removal_reaches_a_home_whose_clock_is_ahead() {
    let (_root, a, b) = crossed_pair().await;
    let start = now_ts();
    // Ann's clock is 15 seconds ahead. Bob removes her seven seconds
    // after receiving her acceptance.
    ann_accepts(&a, &b, start + 17).await;
    bob_receives_acceptance(&a, &b, start + 3);
    let ann = a.store.local_profile_did();
    b.service
        .remove_contact(&b.store, &b.identity.profile, ann, start + 10)
        .await
        .unwrap();
    let word = &b.store.resendable_contact_revocations(1).unwrap()[0];
    let direct = a.service.direct_message_service();
    direct
        .register_verified_context_for_test(a.store.clone(), a.identity.profile.clone())
        .unwrap();
    let receipt = direct
        .receive_contact_revocation(&word.envelope, b.store.local_device_did(), start + 26)
        .unwrap();
    let verified = crate::collaboration_discovery::verify_collaboration_contact_revocation(
        &word.envelope,
        &b.service.network_profile(),
        start + 11,
    )
    .unwrap();
    let receipt =
        verify_collaboration_acceptance_receipt(&receipt, verified.message(), start + 11).unwrap();
    assert_eq!(receipt.accepting_endpoint_did(), a.store.local_device_did());
    b.store
        .settle_local_contact_revocation(ann, start + 11)
        .unwrap();
    assert!(b
        .store
        .resendable_contact_revocations(1)
        .unwrap()
        .is_empty());
    let snapshot = a.store.snapshot().unwrap();
    assert!(snapshot.contacts().is_empty());
    assert_eq!(snapshot.removed()[0].removed_at(), start + 17);
    assert_eq!(verified.message().envelope().payload.created_at, start + 10);

    // Bob asks again before his clock reaches the time of the removal.
    b.service
        .send_profile_contact_request(&b.store, ann, &[], &b.identity.profile, start + 12)
        .await
        .unwrap();
    let pending = b.store.outgoing_pending_requests(start + 12).unwrap();
    assert_eq!(pending.len(), 1);
    // It is newer than the removal, which counts as made at start + 17.
    assert_eq!(pending[0].created_at, start + 18);
    ann_accepts(&a, &b, start + 28).await;
    bob_receives_acceptance(&a, &b, start + 14);
    assert_eq!(
        b.store.snapshot().unwrap().contacts()[0].added_at(),
        start + 28
    );
}

#[tokio::test]
async fn a_removal_retry_spares_the_contact_when_the_faster_home_asks_again() {
    let (_root, a, b) = crossed_pair().await;
    let start = now_ts();
    // Settle both original requests so Ann can send a fresh one. She accepts
    // his before she hears that he accepted hers, which would end it.
    ann_accepts(&a, &b, start + 17).await;
    bob_receives_acceptance(&a, &b, start + 3);
    bob_receives_acceptance(&b, &a, start + 18);
    let (ann, bob) = (a.store.local_profile_did(), b.store.local_profile_did());
    b.service
        .remove_contact(&b.store, &b.identity.profile, ann, start + 10)
        .await
        .unwrap();
    let word = &b.store.resendable_contact_revocations(1).unwrap()[0];
    let direct = a.service.direct_message_service();
    direct
        .register_verified_context_for_test(a.store.clone(), a.identity.profile.clone())
        .unwrap();
    let deliver =
        |at| direct.receive_contact_revocation(&word.envelope, b.store.local_device_did(), at);
    deliver(start + 26).unwrap();
    a.service
        .send_profile_contact_request(&a.store, bob, &[], &a.identity.profile, start + 27)
        .await
        .unwrap();
    ann_accepts(&b, &a, start + 13).await;
    bob_receives_acceptance(&b, &a, start + 29);
    assert_eq!(a.store.snapshot().unwrap().contacts().len(), 1);
    deliver(start + 30).unwrap();
    let snapshot = a.store.snapshot().unwrap();
    assert_eq!(snapshot.contacts().len(), 1);
    assert_eq!(snapshot.contacts()[0].added_at(), start + 18);
}

/// Two contacts whose Homes both offer the command set.
pub(crate) async fn two_that_can_talk() -> (tempfile::TempDir, Home, Home) {
    let (root, a, b) = two_contacts().await;
    for home in [&a, &b] {
        write_config(home, &root.path().join("m"), "");
        let direct = home.service.direct_message_service();
        let profile = home.identity.profile.clone();
        direct
            .register_verified_context_for_test(home.store.clone(), profile)
            .unwrap();
        direct.start_commands(home.store.data_root()).unwrap();
    }
    (root, a, b)
}

/// Until this is dropped no command of this Home gets past the look at who asks.
pub(crate) fn hold_commands(direct: &CollaborationDirectMessageService) -> impl Drop + '_ {
    direct.inner.contexts.lock().unwrap()
}

fn write_config(home: &Home, folder: &Path, more: &str) {
    let folder = toml::Value::String(folder.display().to_string());
    let text = format!("command_set = true\ncommand_set_folder = {folder}\n{more}");
    std::fs::write(home.store.data_root().join("config.toml"), text).unwrap();
}

#[test]
fn two_homes_talk_and_only_with_the_right_that_was_given() {
    let name = "two_homes_talk_and_only_with_the_right_that_was_given";
    if alone(module_path!(), name) {
        in_a_runtime(two_homes_talk());
    }
}

async fn two_homes_talk() {
    let (root, a, b) = two_contacts().await;
    let homes = [&a, &b];
    for home in homes {
        write_config(home, &root.path().join("m"), "");
        home.service
            .direct_message_service()
            .register_verified_context_for_test(home.store.clone(), home.identity.profile.clone())
            .unwrap();
    }
    let person = |home: &Home| home.store.local_profile_did().to_string();
    let (ann, bob) = (person(&a), person(&b));
    let (ann, bob) = (ann.as_str(), bob.as_str());
    let (anns, bobs) = (App::open(&a, "a-1"), App::open(&b, "b-1"));
    let call_bob = format!("elastos://voicecall:{bob}");
    let calls_me = "elastos://voicecall:self";
    let offer = |home: &Home| {
        let direct = home.service.direct_message_service();
        direct.start_commands(home.store.data_root()).unwrap();
        direct.inner.commands.get().is_some()
    };

    // Off, a Home offers nothing, and the names mean nothing to it.
    assert!(!offer(&a), "switched off");
    let media = MediaCall::Next {
        session: "s".into(),
    };
    assert!(anns.command(&call_bob, dial(bob)).await.is_err());
    let token = anns.grant(&call_bob, Action::Message);
    assert!(anns.media_with(&token, &call_bob, &media).await.is_err());
    command_set::turn_on();
    let early = anns.command(&call_bob, dial(bob)).await;
    assert_eq!(early, Err("carrier-offline".into()), "not started yet");
    assert!(homes.into_iter().all(offer));

    // Ann calls, it rings at Bob's under her name, and he takes it.
    let (mut ann_saw, mut bob_saw) = (0, 0);
    let session = anns.session(&call_bob, dial(bob)).await;
    let Event::Ringing(ring) = bobs.hears(calls_me, &mut bob_saw).await else {
        panic!("it does not ring");
    };
    assert_eq!((ring.person.as_str(), ring.incoming), (ann, true));
    let taken = bobs.command(calls_me, answered(&session)).await;
    assert_eq!(taken, Ok(Outcome::Done {}));
    let ringing = anns.hears(&call_bob, &mut ann_saw).await;
    assert!(matches!(ringing, Event::Ringing(ring) if ring.person == bob));
    let taken = anns.hears(&call_bob, &mut ann_saw).await;
    assert_eq!(taken, Event::Answered(session.clone()));

    // Half a second of sound each way, whole and in its order.
    let talk = async |app: &App, right: &str, from: u8| {
        let token = app.grant(right, Action::Message);
        for position in 0..25 {
            let (session, frame) = (session.clone(), sound(from, position));
            let sent = MediaCall::Send { session, frame };
            let sent = app.media_with(&token, right, &sent).await;
            assert_eq!(sent, Ok(Outcome::Done {}));
        }
    };
    let next = MediaCall::Next {
        session: session.clone(),
    };
    let listen = async |app: &App, right: &str, from: u8| {
        let token = app.grant(right, Action::Message);
        for position in 0..25 {
            let heard = app.media_with(&token, right, &next).await;
            assert_eq!(heard, Ok(Outcome::Frame(sound(from, position))));
        }
    };
    tokio::join!(
        talk(&anns, &call_bob, 0x55),
        talk(&bobs, calls_me, 0xaa),
        listen(&bobs, calls_me, 0x55),
        listen(&anns, &call_bob, 0xaa),
    );

    // Every call shows its right, a frame too. Nothing else stands in for it.
    let bob_by_text = format!("elastos://messaging:{bob}");
    let foreign = App::open(&a, "a-2");
    for (what, token) in [
        ("none", String::new()),
        ("another service", anns.grant(&bob_by_text, Action::Message)),
        ("another action", anns.grant(&call_bob, Action::Read)),
        ("self", anns.grant(calls_me, Action::Message)),
        ("a wider name", anns.grant("elastos://*", Action::Message)),
        ("another Home's", foreign.grant(&call_bob, Action::Message)),
    ] {
        let refused = Err("capability_denied".to_string());
        let framed = anns.media_with(&token, &call_bob, &next).await;
        assert_eq!(framed, refused, "a frame with {what}");
        if what != "a wider name" {
            let dialed = anns.command_with(&token, &call_bob, &dial(bob)).await;
            assert!(dialed.is_err(), "a call with {what}");
        }
    }
    let mut narrow = App::open(&a, "a-1");
    let declared = &mut narrow.context.manifest_capabilities;
    declared.retain(|bound| bound.resource != "elastos://voicecall:*");
    assert_eq!(
        declared.len(),
        9,
        "it still names calls to this person's own"
    );
    let token = narrow.grant(&call_bob, Action::Message);
    for heard in [
        narrow.media_with(&token, &call_bob, &next).await,
        narrow.command(&call_bob, dial(bob)).await,
    ] {
        assert!(heard.is_err(), "the manifest does not name this");
    }
    let mut elsewhere = App::open(&a, "a-1");
    elsewhere.context.session_id = "a-9".into();
    let token = elsewhere.grant(&call_bob, Action::Message);
    for heard in [
        elsewhere.command(&call_bob, dial(bob)).await,
        elsewhere.media_with(&token, &call_bob, &next).await,
    ] {
        assert_eq!(heard, Err("denied".into()), "nobody of this Home opened it");
    }

    // Bob's app is closed: Ann hears the end, and nothing of it is left.
    launch_ended(&bobs.launch);
    let ended = anns.hears(&call_bob, &mut ann_saw).await;
    assert_eq!(ended, Event::Ended(session.clone(), None));

    // What Inbox says. A contact chose their own name, so it is quoted.
    let folder = a.store.data_root();
    let sentence = |resource: &str| {
        request_sentence(folder, a.store.principal_id(), "talk", resource).unwrap()
    };
    assert_eq!(sentence(&call_bob), "talk wants to call \"Bob\" as you.");
    let stranger = elastos_identity::derive_did(&[7; 32]).1;
    let unknown = sentence(&format!("elastos://email:{stranger}"));
    let words = "talk wants to write email to a person who is not one of your contacts as you.";
    assert_eq!(unknown, words);
    for service in Service::ALL {
        for whom in ["self", bob] {
            let said = sentence(&format!("elastos://{}:{whom}", service.name()));
            for never in ["internet", "network", "carrier", "did:"] {
                assert!(!said.to_lowercase().contains(never), "{said}");
            }
        }
    }
    let other = "elastos://messaging/inbox/send";
    assert!(request_sentence(folder, a.store.principal_id(), "talk", other).is_none());

    // Only a contact can be named, and only the contact's own key speaks for
    // them.
    let to_stranger = format!("elastos://messaging:{stranger}");
    let sent = anns.command(&to_stranger, text(&stranger)).await;
    assert_eq!(sent, Err("rejected".into()));
    let people =
        |home: &Home| Contacts(Arc::downgrade(&home.service.direct_message_service().inner));
    let (at_ann, at_bob) = (people(&a), people(&b));
    let signed = at_bob.sign(bob, b"words").unwrap();
    assert!(at_ann.signed_by(ann, bob, b"words", &signed));
    assert!(!at_ann.signed_by(ann, bob, b"other", &signed));
    let own = at_ann.sign(ann, b"words").unwrap();
    assert!(!at_ann.signed_by(ann, bob, b"words", &own), "Ann's own key");
    assert_eq!(at_ann.sign(bob, b"words"), None, "a key for Bob");
    assert!(!at_ann.know_each_other(ann, &stranger));

    // Bob removes Ann while they talk. Her Home does not know yet, and his
    // ends the call and takes nothing.
    let sent = anns.command(&bob_by_text, text(bob)).await;
    assert!(matches!(sent, Ok(Outcome::Message(_))), "{sent:?}");
    let bobs = App::open(&b, "b-2");
    let session = anns.session(&call_bob, dial(bob)).await;
    let ringing = bobs.hears(calls_me, &mut bob_saw).await;
    assert!(matches!(ringing, Event::Ringing(ring) if ring.session == session));
    let taken = bobs.command(calls_me, answered(&session)).await;
    assert_eq!(taken, Ok(Outcome::Done {}));
    let anns_token = anns.grant(&call_bob, Action::Message);
    let frame = MediaCall::Send {
        session: session.clone(),
        frame: sound(0x55, 0),
    };
    let sent = anns.media_with(&anns_token, &call_bob, &frame).await;
    assert_eq!(sent, Ok(Outcome::Done {}));
    let bobs_token = bobs.grant(calls_me, Action::Message);
    let next = MediaCall::Next {
        session: session.clone(),
    };
    let heard = bobs.media_with(&bobs_token, calls_me, &next).await;
    assert_eq!(heard, Ok(Outcome::Frame(sound(0x55, 0))));
    b.service
        .remove_contact(&b.store, &b.identity.profile, ann, now_ts())
        .await
        .unwrap();
    let heard = bobs.media_with(&bobs_token, calls_me, &next).await;
    assert_eq!(heard, Err("rejected".into()), "the call is over");
    let ended = bobs.hears(calls_me, &mut bob_saw).await;
    assert_eq!(ended, Event::Ended(session.clone(), None));
    let sent = anns.command(&bob_by_text, text(bob)).await;
    assert_eq!(sent, Err("rejected".into()));

    // Bob's Home stops.
    b.service.direct_message_service().stop_commands().await;
    let sent = anns.command(&call_bob, dial(bob)).await;
    assert_eq!(sent, Err("unreachable".into()));
}

/// Bob removes Ann while her call rings, so no way for frames stands yet. Her
/// Home ends the call when it gets his word of the removal.
#[test]
fn a_call_ends_at_the_home_that_hears_of_the_removal() {
    let name = "a_call_ends_at_the_home_that_hears_of_the_removal";
    if !alone(module_path!(), name) {
        return;
    }
    command_set::turn_on();
    in_a_runtime(async {
        let (_root, a, b) = two_that_can_talk().await;
        let (ann, bob) = (a.store.local_profile_did(), b.store.local_profile_did());
        let anns = App::open(&a, "a-1");
        let call_bob = format!("elastos://voicecall:{bob}");
        let session = anns.session(&call_bob, dial(bob)).await;
        let mut saw = 0;
        let ringing = anns.hears(&call_bob, &mut saw).await;
        assert!(matches!(ringing, Event::Ringing(_)), "{ringing:?}");
        let now = now_ts();
        bob_receives_acceptance(&a, &b, now);
        b.service
            .remove_contact(&b.store, &b.identity.profile, ann, now)
            .await
            .unwrap();
        let word = b.store.resendable_contact_revocations(1).unwrap();
        a.service
            .direct_message_service()
            .receive_contact_revocation(&word[0].envelope, b.store.local_device_did(), now)
            .unwrap();
        let ended = anns.hears(&call_bob, &mut saw).await;
        assert_eq!(ended, Event::Ended(session, None));

        // They add each other again and answer a new call. A retry of
        // the first removal still gets a receipt and leaves the call up.
        b.service
            .send_profile_contact_request(&b.store, ann, &[], &b.identity.profile, now + 1)
            .await
            .unwrap();
        ann_accepts(&a, &b, now + 2).await;
        bob_receives_acceptance(&a, &b, now + 3);
        let session = anns.session(&call_bob, dial(bob)).await;
        let bobs = App::open(&b, "b-1");
        let taken = bobs
            .command("elastos://voicecall:self", answered(&session))
            .await;
        assert_eq!(taken, Ok(Outcome::Done {}));
        a.service
            .direct_message_service()
            .receive_contact_revocation(&word[0].envelope, b.store.local_device_did(), now + 4)
            .unwrap();
        let token = anns.grant(&call_bob, Action::Message);
        let frame = MediaCall::Send {
            session,
            frame: sound(0x55, 0),
        };
        let sent = anns.media_with(&token, &call_bob, &frame).await;
        assert_eq!(sent, Ok(Outcome::Done {}));

        // Sign another removal without closing Bob's end of the media pipe.
        let signer = crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
            b.identity.device_key.clone(),
            b.service.network_profile(),
            Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        )
        .await
        .unwrap();
        signer
            .remove_contact(&b.store, &b.identity.profile, ann, now + 5)
            .await
            .unwrap();
        let next = &b.store.resendable_contact_revocations(1).unwrap()[0];
        let direct = a.service.direct_message_service();
        let deliver = || {
            direct.receive_contact_revocation(&next.envelope, b.store.local_device_did(), now + 6)
        };
        let mut first = Ok(Vec::new());
        assert!(elastos_common::durable_file::stop_after(3, || first = deliver()).is_none());
        assert!(first.is_err());
        assert!(a.store.snapshot().unwrap().contacts().is_empty());
        deliver().unwrap();
        let sent = anns.media_with(&token, &call_bob, &frame).await;
        assert_eq!(sent, Err("rejected".into()));
    });
}

/// An app beside its Home waits for a frame, and its right ends meanwhile.
#[test]
fn a_frame_that_comes_after_the_right_ended_is_not_handed_out() {
    let name = "a_frame_that_comes_after_the_right_ended_is_not_handed_out";
    if !alone(module_path!(), name) {
        return;
    }
    command_set::turn_on();
    in_a_runtime(async {
        let (_root, a, b) = two_that_can_talk().await;
        let bob = b.store.local_profile_did();
        let (anns, bobs) = (App::open(&a, "a-1"), App::open(&b, "b-1"));
        let call_bob = format!("elastos://voicecall:{bob}");
        let calls_me = "elastos://voicecall:self";
        let session = anns.session(&call_bob, dial(bob)).await;
        let taken = bobs.command(calls_me, answered(&session)).await;
        assert_eq!(taken, Ok(Outcome::Done {}));
        let token = anns.grant(&call_bob, Action::Message);
        let next = MediaCall::Next {
            session: session.clone(),
        };
        let right_ends = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let id = *crate::app_grant_id::grant_behind(&token).unwrap().id();
            let rights = &anns.context.capability_manager;
            rights.revoke(id, "taken back").await.unwrap();
            let token = bobs.grant(calls_me, Action::Message);
            let frame = sound(0xaa, 0);
            let send = MediaCall::Send { session, frame };
            bobs.media_with(&token, calls_me, &send).await.unwrap();
        };
        let (heard, ()) = tokio::join!(anns.media_with(&token, &call_bob, &next), right_ends);
        assert_eq!(heard, Err("capability_denied".into()));
    });
}

#[test]
fn a_service_without_its_module_is_offline_and_the_others_go_on() {
    let name = "a_service_without_its_module_is_offline_and_the_others_go_on";
    if !alone(module_path!(), name) {
        return;
    }
    command_set::turn_on();
    in_a_runtime(async {
        let (root, a, b) = two_contacts().await;
        let more = "[command_set_modules]\nvideocall = \"satellite\"\nemail = \"same-computer\"\n";
        for (home, more) in [(&a, more), (&b, "")] {
            write_config(home, &root.path().join("m"), more);
            let direct = home.service.direct_message_service();
            direct
                .register_verified_context_for_test(
                    home.store.clone(),
                    home.identity.profile.clone(),
                )
                .unwrap();
            direct.start_commands(home.store.data_root()).unwrap();
        }
        let bob = b.store.local_profile_did();
        let app = App::open(&a, "a-1");
        for (service, works) in [("videocall", false), ("voicecall", true)] {
            let right = format!("elastos://{service}:{bob}");
            match app.command(&right, dial(bob)).await {
                Ok(Outcome::Session(_)) => assert!(works, "{service}"),
                other => {
                    assert_eq!(other, Err("carrier-offline".into()));
                    assert!(!works, "{service}");
                }
            }
        }
    });
}

/// Somebody who only visits this Home reaches nobody in its name, also with a
/// right that a person of the Home could use.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn a_visitor_reaches_nobody() {
    use crate::enclave::bridge::{current, tests::with_guest};
    use crate::resource_bridge::ActivationStopFlag;
    if !alone(module_path!(), "a_visitor_reaches_nobody") {
        return;
    }
    command_set::turn_on();
    with_guest(|_| {
        let guest = current().expect("a visit");
        in_a_runtime(async {
            let (root, a, b) = two_contacts().await;
            write_config(&a, &root.path().join("m"), "");
            let direct = a.service.direct_message_service();
            let profile = a.identity.profile.clone();
            direct
                .register_verified_context_for_test(a.store.clone(), profile)
                .unwrap();
            direct.start_commands(a.store.data_root()).unwrap();
            let bob = b.store.local_profile_did();
            let right = format!("elastos://messaging:{bob}");
            let next = MediaCall::Next {
                session: "s".into(),
            };
            let mut app = App::open(&a, "a-1");
            for (visits, said) in [(false, "unreachable"), (true, "denied")] {
                app.context.stop = Some(Arc::new(ActivationStopFlag {
                    guest: visits.then(|| guest.clone()),
                    ..Default::default()
                }));
                let sent = app.command(&right, text(bob)).await;
                assert_eq!(sent, Err(said.into()));
                let token = app.grant(&right, Action::Message);
                let framed = app.media_with(&token, &right, &next).await;
                let said = if visits {
                    "capability_denied"
                } else {
                    "rejected"
                };
                assert_eq!(framed, Err(said.into()));
            }
        });
        Ok(())
    })
    .unwrap();
}

/// `config.toml` turns it on, and nothing else does.
#[test]
fn only_a_plain_true_in_the_settings_turns_it_on() {
    let name = "only_a_plain_true_in_the_settings_turns_it_on";
    if !alone(module_path!(), name) {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let read = |text: Option<&str>| {
        if let Some(text) = text {
            std::fs::write(home.path().join("config.toml"), text).unwrap();
        }
        crate::config_file::read_command_set_switch(home.path());
        command_set::is_on()
    };
    for off in [
        None,
        Some(""),
        Some("command_set = false"),
        Some("command_set = \"true\""),
        Some("command_set = 1"),
        Some("[command_set]\non = true"),
        Some("command_set = true\nand this is no TOML"),
        Some("[command_set_modules]\nemail = \"same-computer\""),
    ] {
        assert!(!read(off), "{off:?}");
    }
    assert!(read(Some("developer_mode = false\ncommand_set = true")));
}
