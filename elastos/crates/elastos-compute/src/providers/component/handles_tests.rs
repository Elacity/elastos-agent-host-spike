//! A real app that speaks the agreed interfaces, in Home's own process and in
//! a worker of its own. Its source is `tests/fixtures/components/handles`.
use super::super::tests::{quiet_v2_engine, v2_ending};
use super::super::*;
use super::Handles;
use crate::providers::bus2_ui::Block as Shown;
use crate::providers::component::app_bus::tests::{asked, home_of, joined_and};
use crate::providers::component::app_bus::WorkerBus;
use elastos_common::worker_load::app::{Answer, Ask, Refusal};
use serde_json::{json, Value};
use std::task::Poll;

type Asked = Arc<Mutex<Vec<Value>>>;

const APP: &[u8] = include_bytes!(
    "../../../../../tests/fixtures/components/handles/handles-conformance.component.wasm"
);
const PNG: &[u8] =
    b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x18\0\0\0\x1e\x08\x02\0\0\0crc.\0\0\0\0IENDcrc.";

fn manifest() -> CapsuleManifest {
    let manifest: CapsuleManifest = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/components/handles/capsule.json"
    ))
    .unwrap();
    manifest.validate().unwrap();
    assert_eq!(manifest.form(), Form::Handles);
    manifest
}

/// Home behind the app: every question gets a token of its own, and every
/// call with a token gets a small picture.
fn bridge(asked: Asked) -> BridgeHostcallAsync {
    Arc::new(move |line, _, _| {
        let request: Value = serde_json::from_str(line).unwrap();
        let request = request["request"].clone();
        let mut asked = asked.lock().unwrap();
        let response = if request["type"] == "request_capability" {
            let token = format!("secret-token-{}", asked.len() + 1);
            json!({"type": "capability_token", "token": token})
        } else if let Some(said) = about_messages(&request) {
            json!({"type": "resource_result", "result": said})
        } else {
            json!({"type": "resource_result", "use_spent": true, "result": {
                "status": "ok", "data": {"content": {"b64": encode_b64(PNG)}, "size": PNG.len()}}})
        };
        asked.push(request);
        let answer = json!({"id": 1, "response": response}).to_string();
        Box::pin(async move { Ok(answer) })
    })
}

/// What the part of Home says that knows people. It knows Ann alone.
fn about_messages(request: &Value) -> Option<Value> {
    let ok = |data: Value| Some(json!({"status": "ok", "data": data}));
    let ann = json!({"conversation": "word-of-ann", "name": "Ann"});
    match (request["type"].as_str()?, request["operation"].as_str()) {
        ("choose_person", _) => ok(ann),
        ("person_again", _) if request["conversation"] == "word-of-ann" => ok(ann),
        ("person_again", _) => {
            Some(json!({"status": "error", "code": "rejected", "message": "nobody"}))
        }
        (_, Some("send")) => ok(json!({"message_id": request["body"]["message_id"]})),
        (_, Some("look_up")) => ok(json!({"state": "failed", "why": "no contact"})),
        (_, Some("shown")) => ok(Value::Null),
        // Not even by mistake does an app hear who somebody is.
        (_, Some("next_event")) => ok(match request["body"]["finished"].as_u64() {
            None => json!({"kind": "received", "message_id": "m-1", "from": "word-of-bob",
                "name": "Bob", "body": "hi", "attachments": ["localhost://WebSpaces/a/b"], "loan": 7}),
            Some(_) => {
                json!({"kind": "changed", "message_id": "m-0", "state": "delivered", "loan": 8})
            }
        }),
        _ => None,
    }
}

struct Run {
    provider: ComponentProvider,
    handle: CapsuleHandle,
    asked: Asked,
}

impl Run {
    async fn start(provider: ComponentProvider) -> Self {
        let asked = Asked::default();
        provider.set_bus_hostcall_async(bridge(asked.clone()));
        let load = provider.load_checked(APP.to_vec(), manifest(), false);
        let handle = load.await.unwrap();
        provider
            .set_bridge_principal(&handle.id, Some("person".into()))
            .await;
        provider.start(&handle).await.unwrap();
        Self {
            provider,
            handle,
            asked,
        }
    }

    /// In Home's own process, or in a worker. Start one after the other: an
    /// app that still runs when a check fails keeps the test from ending.
    async fn within(a_worker: bool) -> Self {
        if a_worker {
            return Self::start(joined_and(true)).await;
        }
        Self::start(ComponentProvider::new()).await
    }

    async fn tells(&self, line: &str) {
        let instances = self.provider.instances.read().await;
        let events = instances[&self.handle.id].events.as_ref().unwrap();
        let line = BusEvent::Message(line.as_bytes().to_vec());
        events.send(line.into()).unwrap();
    }

    /// The screen on which the button says this.
    async fn shows(&self, label: &str) -> Frame {
        let label = crate::providers::bus2_ui::Span::Plain(label.into());
        let looks = async {
            loop {
                let shown = self
                    .provider
                    .read_v2_frame(Some("person"), &self.handle.id.0);
                if let Some(frame) = shown.await {
                    let is =
                        |it: &Shown| matches!(it, Shown::Button { spans, .. } if spans[0] == label);
                    if frame.nodes.iter().any(is) {
                        return frame;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let shown = tokio::time::timeout(Duration::from_secs(10), looks).await;
        if let Ok(frame) = shown {
            return frame;
        }
        self.tells("end").await;
        panic!(
            "no screen: {}",
            v2_ending(&self.provider, &self.handle).await
        )
    }

    async fn presses(&self, revision: u64) -> std::result::Result<(), &'static str> {
        let (person, app) = (Some("person"), &self.handle.id.0);
        self.provider
            .press_v2_frame(person, app, revision, "go")
            .await
    }

    /// Everything that the app wrote down.
    async fn ends(self) -> (String, Vec<Value>) {
        self.tells("end").await;
        let said = v2_ending(&self.provider, &self.handle).await;
        let asked = self.asked.lock().unwrap().clone();
        assert!(!said.contains("secret-token"), "{said}");
        (said, asked)
    }
}

/// A test that fails leaves no app behind, which would hold up the others.
impl Drop for Run {
    fn drop(&mut self) {
        for instance in self
            .provider
            .instances
            .try_read()
            .iter()
            .flat_map(|it| it.values())
        {
            raise_flag(&instance.stop_requested, &instance.wake);
            raise_flag(&instance.cancel_requested, &instance.wake);
        }
    }
}

/// The calls with a right, by the token that Home used for them.
fn calls(asked: &[Value]) -> Vec<(&str, &str)> {
    let calls = asked.iter().filter(|it| it["type"] == "resource_invoke");
    calls
        .map(|it| (it["token"].as_str().unwrap(), it["uri"].as_str().unwrap()))
        .collect()
}

#[tokio::test]
async fn a_right_is_a_handle_that_ends_when_it_is_taken_back() {
    for a_worker in [false, true] {
        let run = Run::within(a_worker).await;
        run.tells("ask localhost://Users/self/a.png read").await;
        run.tells("ask localhost://Users/self/b.png read").await;
        run.tells("read 0").await;
        run.tells("show one 0 1").await;
        run.shows("one").await;
        let (home, id) = (&run.provider, &run.handle.id);
        home.deliver_grant_revoked(id, "secret-token-1")
            .await
            .unwrap();
        run.tells("read 0").await;
        run.tells("read 1").await;
        run.tells("show two 0").await;
        run.tells("drop 1").await;
        run.tells("read 1").await;
        let (said, asked) = run.ends().await;
        for words in [
            "ask: 0 is 1 localhost://Users/self/a.png read; ask: 1 is 2 localhost://Users/self/b.png read",
            "read: ok ",
            "over: 1; read: denied(the grant is closed); read: ok ",
            "show: denied(right:1 was revoked); drop: let go; read: not found(this app let go of it)",
        ] {
            assert!(said.contains(words), "{words}: {said}");
        }
        // Home itself works with the token, and only while the right stands.
        let reads = calls(&asked);
        let first = ("secret-token-1", "localhost://Users/self/a.png");
        let second = ("secret-token-2", "localhost://Users/self/b.png");
        assert_eq!(reads.first(), Some(&first));
        assert_eq!(reads.last(), Some(&second));
    }
}

/// A handle is a number into the table of one run. What a taken over process
/// of another run, or of a later start, writes in its place is refused.
#[tokio::test]
async fn a_right_of_one_run_is_worthless_in_every_other() {
    let of_run = || {
        let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
        state.form = Form::Handles;
        state.async_hostcall = Some(bridge(Asked::default()));
        home_of(true, state)
    };
    let (mut first, mut second) = (of_run(), of_run());
    let file = "localhost://Users/self/a.png";
    let ask = Ask::Request {
        resource: file.into(),
        actions: vec!["read".into()],
        reason: "a test".into(),
    };
    let (answer, _) = asked(&mut first.0, 1, ask, b"").await;
    let Answer::Granted { id, .. } = answer else {
        panic!("{answer:?}");
    };
    assert!(
        !id.contains("token"),
        "the app's process has no token: {id}"
    );
    let read = |right: &str| Ask::Invoke {
        resource: file.into(),
        operation: "read".into(),
        grant: Some(right.into()),
        streamed: false,
    };
    let all = br#"{"max_bytes":64}"#;
    let (answer, bytes) = asked(&mut first.0, 2, read(&id), all).await;
    assert!(matches!(answer, Answer::Invoked { .. }), "{answer:?}");
    assert_eq!(bytes, PNG);
    for (place, stolen) in ["secret-token-1", id.as_str()].into_iter().enumerate() {
        for (run, home) in [&mut first, &mut second].into_iter().enumerate() {
            if (run, stolen) == (0, id.as_str()) {
                continue;
            }
            let (answer, bytes) = asked(&mut home.0, 3 + place as u64, read(stolen), all).await;
            let denied = matches!(
                &answer,
                Answer::Refused {
                    why: Refusal::Denied,
                    ..
                }
            );
            assert!(denied && bytes.is_empty(), "{stolen} in {run}: {answer:?}");
        }
    }
}

/// The app gets a handle for the one file, and learns neither its name nor
/// its folder.
#[tokio::test]
async fn a_chosen_file_comes_as_a_handle() {
    for a_worker in [false, true] {
        let run = Run::within(a_worker).await;
        run.tells("show choose").await;
        let revision = run.shows("choose").await.revision;
        let file = "localhost://Users/person/Private/diary.png";
        let issue = |_: &str| Ok(("secret-token-file".to_string(), file.to_string()));
        let app = &run.handle.id.0;
        let picked = PickerInput::Select {
            resource: file,
            issue: &issue,
        };
        let home = &run.provider;
        home.pick_v2_frame("person", app, revision, "pick", picked)
            .await
            .unwrap();
        run.tells("read 0").await;
        let (said, asked) = run.ends().await;
        let words = format!(
            "on {revision} pick: picked, 0 is 1 localhost://picker/selection read; read: ok "
        );
        assert!(said.contains(&words), "{said}");
        assert!(
            !said.contains("diary") && !said.contains("Private"),
            "{said}"
        );
        assert_eq!(calls(&asked), [("secret-token-file", file)]);
    }
}

#[tokio::test]
async fn every_input_names_the_screen_it_was_made_on() {
    for a_worker in [false, true] {
        let run = Run::within(a_worker).await;
        run.tells("show keep").await;
        let old = run.shows("keep").await.revision;
        run.presses(old).await.unwrap();
        run.tells("show delete").await;
        let new = run.shows("delete").await.revision;
        // Home itself takes nothing for the screen that is gone.
        assert_eq!(run.presses(old).await, Err("the frame revision is stale"));
        run.presses(new).await.unwrap();
        let (said, _) = run.ends().await;
        for words in [
            format!("show: revision {old}"),
            format!("on {old} go: pressed; show: revision {new}; on {new} go: pressed"),
        ] {
            assert!(said.contains(&words), "{words}: {said}");
        }
    }
}

/// The general call of the agreed form is a closed list, whatever the app was
/// allowed. Home refuses the rest before anything hears of it.
#[tokio::test]
async fn the_general_call_reaches_what_is_on_its_list_and_nothing_else() {
    for a_worker in [false, true] {
        let run = Run::within(a_worker).await;
        run.tells("ask localhost://object/list read").await;
        run.tells("call 0 localhost://object/list list").await;
        let refused = [
            "localhost://wallet/status status",
            "elastos://chain/esc/status status",
            "localhost://did/get_did get_did",
            "elastos://content/fetch fetch",
            "localhost://something-new/x look",
            "elastos://content/fetch read",
            "elastos://connections/ask/chess.example ask",
        ];
        for line in refused {
            run.tells(&format!("call 0 {line}")).await;
        }
        let (said, asked) = run.ends().await;
        let no = format!("call: denied({NOT_IN_THE_GENERAL_CALL})");
        assert_eq!(said.matches(&no).count(), refused.len(), "{said}");
        assert_eq!(
            calls(&asked),
            [("secret-token-1", "localhost://object/list")]
        );
    }
}

const SEND: &str = "elastos://messaging/inbox/send";
const NEXT: &str = "elastos://messaging/inbox/next_event";
const SHOWN: &str = "elastos://messaging/inbox/shown";

/// A person is a handle, the right to write to people is another one, and
/// neither does the work of the other. Home's inbox gets the conversation, the
/// text and the token of the very right that the app lent.
#[tokio::test]
async fn a_message_needs_a_person_and_the_right_for_this_call() {
    let run = Run::start(joined_and(true)).await;
    for line in ["choose", "again word-of-ann", "again word-of-eve"] {
        run.tells(line).await;
    }
    for resource in [SEND, NEXT, SHOWN] {
        run.tells(&format!("ask {resource} message")).await;
    }
    for line in [
        "send 0 0 hello you",
        "send 1 1 the right to receive",
        "next 0",
        "next 1",
        "next 1",
        "look 1 m-0",
        "look 2 m-0",
        "shown 1 m-1",
        "shown 2 m-1",
    ] {
        run.tells(line).await;
    }
    run.tells("show done").await;
    run.shows("done").await;
    let home = &run.provider;
    home.deliver_grant_revoked(&run.handle.id, "secret-token-4")
        .await
        .unwrap();
    run.tells("send 0 0 too late").await;
    let (said, asked) = run.ends().await;
    let no = |what: &str| format!("no capability(this is no right for {what}, or it is over)");
    for words in [
        "choose: 0 is word-of-ann Ann; again: 1 is word-of-ann Ann; again: rejected(nobody)".into(),
        format!("send: {}", no("send")),
        format!("next: {}", no("next_event")),
        "next: m-1 from 2 is word-of-bob Bob, hi, 1 files; next: m-0 delivered".into(),
        format!("look: failed(no contact); look: {}", no("look_up")),
        format!("shown: {}; shown: told", no("shown")),
        format!("over: 1; send: {}", no("send")),
    ] {
        assert!(said.contains(&words), "{words}: {said}");
    }
    let expected = [
        ("secret-token-4", SEND),
        ("secret-token-5", NEXT),
        ("secret-token-5", NEXT),
        ("secret-token-5", NEXT),
        ("secret-token-6", SHOWN),
    ];
    assert_eq!(calls(&asked), expected);
    let sent = asked.iter().find(|it| it["operation"] == "send").unwrap();
    let body = &sent["body"];
    assert_eq!(body["conversation"], "word-of-ann");
    assert_eq!(body["body"], "hello you");
    assert!(body.get("to").is_none(), "{body}");
    assert!(said.contains(&format!("send: {}", body["message_id"].as_str().unwrap())));
    let waits: Vec<_> = asked
        .iter()
        .filter(|it| it["operation"] == "next_event")
        .collect();
    assert_eq!(waits[0]["body"], json!({"handles": true}));
    assert_eq!(waits[1]["body"], json!({"handles": true, "finished": 7}));
}

/// Each form of an app has its own calls. A process that was taken over cannot
/// use those of the other form, nor any without the package in its manifest.
#[tokio::test]
async fn a_process_has_only_the_message_calls_of_its_own_form() {
    use elastos_common::worker_load::app::{pack, FromWorker, Messaging};
    let calls = || {
        let earlier: [Ask<Shown>; 2] = [
            Ask::SendMessage {
                to: "did:key:z6Mk".into(),
                attachments: Vec::new(),
            },
            Ask::NextMessage { finished: None },
        ];
        let agreed = [Ask::Messaging {
            call: Messaging::Choose {},
        }];
        (earlier, agreed)
    };
    for (form, pinned) in [
        (Form::Handles, true),
        (Form::Earlier, true),
        (Form::Handles, false),
    ] {
        let (earlier, agreed) = calls();
        for (its_form, ask) in (earlier.into_iter().map(|ask| (Form::Earlier, ask)))
            .chain(agreed.into_iter().map(|ask| (Form::Handles, ask)))
        {
            let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
            state.form = form;
            state.async_hostcall = Some(bridge(Asked::default()));
            let mut manifest = manifest();
            if !pinned {
                manifest.wit_interfaces.remove(MESSAGING_PIN);
            }
            let (_events, received) = mpsc::unbounded_channel();
            let revoked = watch::Sender::new(0).subscribe();
            let mut home =
                WorkerBus::new(state, &manifest, Arc::default(), received, revoked, None);
            let taken = home.receive(pack(&FromWorker::Ask { id: 1, ask }, b"").unwrap());
            assert_eq!(
                taken.is_ok(),
                pinned && form == its_form,
                "{form:?} {its_form:?}"
            );
        }
    }
}

/// It ends by itself then, and nobody has to interrupt it.
#[tokio::test]
async fn home_says_when_it_ends_an_app() {
    for provider in [ComponentProvider::new(), joined_and(true)] {
        let load = provider.load_checked(APP.to_vec(), manifest(), false);
        let handle = load.await.unwrap();
        provider
            .set_activation_order(&handle.id, Arc::default())
            .await;
        let mut resident = provider.start_resident(&handle).await.unwrap();
        provider.stop(&handle).await.unwrap();
        assert_eq!(resident.ended().await, ActivationOutcome::Stopped);
    }
}

#[test]
fn the_same_right_has_one_key_and_a_new_one_another() {
    let mut handles = Handles::default();
    assert_eq!(handles.key("right:1"), 1);
    assert_eq!(handles.key("shared-file:a"), 2);
    assert_eq!(handles.key("right:1"), 1);
}

/// An app that never lets go of a handle is refused the next one, and goes on.
/// What a person hands over finds a place even then.
#[test]
fn a_run_with_too_many_handles_gets_no_more_until_it_lets_go() {
    let mut handles = Handles::default();
    let ann = || super::Whom {
        conversation: "word-of-ann".into(),
        name: "Ann".into(),
    };
    let first = handles.give_person(ann(), handles.place().expect("a first one"));
    let mut given = 1;
    while let Some(place) = handles.place() {
        handles.give_person(ann(), place);
        given += 1;
    }
    assert_eq!(given, super::MOST);
    let file = handles.give_file("file:1".into(), "localhost://picker/given/file:1".into());
    assert!(handles.place().is_none());
    handles.take_away(file).unwrap();
    // The table has a hole now, and the app as many as it may have.
    assert!(handles.place().is_none());
    handles.take_person_away(first).unwrap();
    let place = handles.place().expect("one that it let go of");
    assert!(handles.place().is_none(), "this one is kept");
    let right = handles.give(read("right:1"), place);
    assert!(handles.place().is_none());
    handles.take_away(right).unwrap();
    // Nobody waits for the answer any more.
    drop(handles.place().expect("the same one"));
    assert!(handles.place().is_some());
}

fn read(name: &str) -> super::Grant {
    super::Grant {
        id: name.into(),
        resource: "localhost://Users/self/a".into(),
        actions: vec!["read".into()],
        expires_at_ms: None,
    }
}

/// An app asks for one right after the other and lets go of each. Its process
/// does not grow with that, and what Home can still take back keeps its key:
/// the app may show what it read with a right that it let go of.
#[test]
fn a_right_that_an_app_let_go_of_is_forgotten_but_for_the_newest() {
    let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
    let gives = |state: &mut ComponentState, name: &str| {
        let place = state.handles.place().unwrap();
        state.handles.give(read(name), place)
    };
    let kept = gives(&mut state, "right:kept");
    let kept = state.handles.held(&kept).key;
    let mut last = Vec::new();
    for number in 0..10_000 {
        let name = format!("right:{number}");
        let right = gives(&mut state, &name);
        last.push((name, state.handles.held(&right).key));
        super::handles::HostGrant::drop(&mut state, right).unwrap();
    }
    assert!(
        state.handles.keys.len() < 2_000,
        "{}",
        state.handles.keys.len()
    );
    // As many as Home's book of one run can hold.
    let mut held = last.split_off(last.len() - crate::providers::screen::MAX_GRANTS);
    held.push(("right:kept".into(), kept));
    for (name, key) in held {
        let told = BusEvent::GrantRevoked(name.clone()).into();
        let said = super::said(told, &mut state);
        assert!(
            matches!(said, Some(super::Event::GrantRevoked(ended)) if ended == key),
            "{name}"
        );
    }
    // A new right never gets the key of one that is forgotten.
    let new = gives(&mut state, "right:0");
    assert!(state.handles.held(&new).key > last[0].1);
}

/// The person is asked only for what the app has a place for. What they said
/// yes to finds one: of several questions at the same time only as many are
/// asked as there are places.
#[tokio::test]
async fn a_run_with_too_many_handles_asks_the_person_nothing() {
    use super::handles::HostWithStore as Rights;
    use super::messaging::{people::HostWithStore as People, types::MessagingError::Busy};
    type Host = HasSelf<ComponentState>;
    let ann = || super::Whom {
        conversation: "word-of-ann".into(),
        name: "Ann".into(),
    };
    let questions = Asked::default();
    let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
    state.async_hostcall = Some(bridge(questions.clone()));
    let mut all = Vec::new();
    while let Some(place) = state.handles.place() {
        all.push(state.handles.give_person(ann(), place));
    }
    let mut store = Store::new(&quiet_v2_engine(), state);
    store.set_fuel(1_000_000).unwrap();
    async fn ask(access: &super::Access) -> V2Result<super::Resource<super::Held>> {
        let file = "localhost://Users/self/a".to_string();
        <Host as Rights<ComponentState>>::request(access, file, vec!["read".into()], "a".into())
            .await
    }
    let (right, choice, again) = store
        .run_concurrent(async |access| {
            let right = ask(access).await;
            let choice = <Host as People<ComponentState>>::choose(access, "a".into()).await;
            let word = "word-of-ann".to_string();
            let again = <Host as People<ComponentState>>::again(access, word).await;
            (right, choice, again)
        })
        .await
        .unwrap();
    assert!(matches!(right, Err(V2BusError::Unavailable(why)) if why == super::TOO_MANY));
    for person in [choice, again] {
        assert!(matches!(person, Err(Busy(why)) if why == super::TOO_MANY));
    }
    assert_eq!(questions.lock().unwrap().len(), 0);

    // One place, and several questions at once, again and again. Home needs a
    // moment for each answer.
    let answers = bridge(questions.clone());
    let slowly: BridgeHostcallAsync = Arc::new(move |line, person, app| {
        let answer = answers(line, person, app);
        Box::pin(async move {
            tokio::task::yield_now().await;
            answer.await
        })
    });
    store.data_mut().async_hostcall = Some(slowly);
    for round in 1..=3 {
        let handles = &mut store.data_mut().handles;
        handles.take_person_away(all.pop().unwrap()).unwrap();
        let (right, other, person) = store
            .run_concurrent(async |access| {
                let word = "word-of-ann".to_string();
                let again = <Host as People<ComponentState>>::again(access, word);
                tokio::join!(ask(access), ask(access), again)
            })
            .await
            .unwrap();
        assert!(right.is_ok());
        assert!(matches!(other, Err(V2BusError::Unavailable(why)) if why == super::TOO_MANY));
        assert!(matches!(person, Err(Busy(why)) if why == super::TOO_MANY));
        assert_eq!(questions.lock().unwrap().len(), round);
        assert_eq!(store.data().handles.live, super::MOST);
    }

    // The app stops waiting for an answer, and the place is free again.
    let handles = &mut store.data_mut().handles;
    handles.take_person_away(all.pop().unwrap()).unwrap();
    let never: BridgeHostcallAsync = Arc::new(|_, _, _| Box::pin(std::future::pending()));
    store.data_mut().async_hostcall = Some(never);
    store
        .run_concurrent(async |access| {
            let mut waits = std::pin::pin!(ask(access));
            let polled =
                std::future::poll_fn(|cx| Poll::Ready(waits.as_mut().poll(cx).is_pending()));
            assert!(polled.await);
            let place = access.with(|mut access| access.get().handles.place());
            assert!(place.is_none());
        })
        .await
        .unwrap();
    assert!(store.data().handles.place().is_some());
}

/// Home answers for a file that it gave to this run, and for no other. The
/// person is not asked about either.
#[tokio::test]
async fn a_made_up_name_of_a_file_brings_no_right_and_no_question() {
    let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
    let questions = Asked::default();
    state.async_hostcall = Some(bridge(questions.clone()));
    let mut home = home_of(true, state);
    for (call, action) in (1..).zip(["read", "write"]) {
        let ask = Ask::Request {
            resource: "localhost://picker/given/shared-file:1".into(),
            actions: vec![action.into()],
            reason: "a test".into(),
        };
        let (answer, _) = asked(&mut home.0, call, ask, b"").await;
        let refused = matches!(
            &answer,
            Answer::Refused {
                why: Refusal::Denied,
                ..
            }
        );
        assert!(refused, "{answer:?}");
    }
    assert!(questions.lock().unwrap().is_empty());
}
