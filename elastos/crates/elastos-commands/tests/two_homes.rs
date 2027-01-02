//! Two Homes on one computer, joined by the stand-in module: every verb, every
//! error, and bytes that really pass.
#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use elastos_commands::{
    Caller, Carried, Carrying, Limits, Module, People, Receiver, SameComputer, Signal, Switchboard,
};
use elastos_common::command_set::{
    Command, CommandError, Event, Frame, MediaCall, Outcome, Reach, Refusal, Ring, Service, Track,
    Whom, MAX_FRAME_BYTES,
};
use sha2::{Digest, Sha256};
use CommandError::{Busy, CarrierOffline, NoCapability, Rejected, Unreachable};

const ANN: &str = "did:key:z6MkAnn";
const BOB: &str = "did:key:z6MkBob";
const CAT: &str = "did:key:z6MkCat";

/// Who knows whom, for all Homes of a test.
#[derive(Default)]
struct Town(Mutex<BTreeSet<(String, String)>>);

impl Town {
    fn new() -> Arc<Self> {
        let town = Arc::new(Self::default());
        for (one, other) in [(ANN, BOB), (BOB, ANN)] {
            town.meet(one, other);
        }
        town
    }

    fn meet(&self, one: &str, other: &str) {
        self.0.lock().unwrap().insert((one.into(), other.into()));
    }

    fn part(&self, one: &str, other: &str) {
        let pair = (one.to_string(), other.to_string());
        self.0.lock().unwrap().remove(&pair);
    }
}

/// What one Home knows. It signs for its own person only.
struct Folk {
    own: String,
    key: String,
    town: Arc<Town>,
}

fn signature(key: &str, words: &[u8]) -> String {
    hex::encode(
        Sha256::new()
            .chain_update(key)
            .chain_update(words)
            .finalize(),
    )
}

impl People for Folk {
    fn know_each_other(&self, me: &str, other: &str) -> bool {
        let pair = (me.to_string(), other.to_string());
        me == self.own && self.town.0.lock().unwrap().contains(&pair)
    }
    fn sign(&self, me: &str, words: &[u8]) -> Option<String> {
        (me == self.own).then(|| signature(&self.key, words))
    }
    fn signed_by(&self, me: &str, other: &str, words: &[u8], signed: &str) -> bool {
        self.know_each_other(me, other) && signature(&format!("key of {other}"), words) == signed
    }
}

const QUICK: Limits = Limits {
    ring: Duration::from_secs(3),
    wait: Duration::from_secs(10),
    per_minute: 120,
};

struct Home {
    board: Switchboard,
    person: String,
}

/// One launch of an app of one person.
#[derive(Clone)]
struct App {
    board: Switchboard,
    who: Caller,
}

impl Home {
    fn with(
        person: &str,
        limits: Limits,
        folk: Arc<Folk>,
        modules: BTreeMap<Service, Arc<dyn Module>>,
    ) -> Self {
        let board = Switchboard::new(folk, modules, limits);
        board.person_here(person);
        Self {
            board,
            person: person.into(),
        }
    }

    fn open(folder: &Path, person: &str, town: &Arc<Town>, limits: Limits) -> Self {
        let folk = folk(person, town);
        let module: Arc<dyn Module> = Arc::new(SameComputer::new(folder.into(), folk.clone()));
        let modules = Service::ALL.map(|service| (service, module.clone()));
        Self::with(person, limits, folk, modules.into())
    }

    fn app(&self, name: &str) -> App {
        self.launch(name, "1")
    }

    fn launch(&self, name: &str, launch: &str) -> App {
        App {
            board: self.board.clone(),
            who: Caller {
                person: self.person.clone(),
                app: name.into(),
                launch: format!("{name} {launch}"),
            },
        }
    }
}

fn folk(person: &str, town: &Arc<Town>) -> Arc<Folk> {
    Arc::new(Folk {
        own: person.into(),
        key: format!("key of {person}"),
        town: town.clone(),
    })
}

fn me(service: Service) -> Reach {
    let whom = Whom::Me;
    Reach { service, whom }
}

fn to(service: Service, person: &str) -> Reach {
    let whom = Whom::Person(person.into());
    Reach { service, whom }
}

impl App {
    async fn ask(&self, reach: &Reach, command: Command) -> Result<Outcome, Refusal> {
        self.board.command(&self.who, reach, command).await
    }

    async fn done(&self, reach: &Reach, command: Command) {
        assert_eq!(self.ask(reach, command).await, Ok(Outcome::Done {}));
    }

    async fn refused(&self, reach: &Reach, command: Command) -> CommandError {
        self.ask(reach, command).await.unwrap_err().error
    }

    async fn session(&self, reach: &Reach, command: Command) -> String {
        match self.ask(reach, command).await {
            Ok(Outcome::Session(session)) => session,
            other => panic!("no session: {other:?}"),
        }
    }

    async fn message(&self, reach: &Reach, command: Command) -> String {
        match self.ask(reach, command).await {
            Ok(Outcome::Message(id)) => id,
            other => panic!("no message: {other:?}"),
        }
    }

    /// The next event, and the word that the app is done with it.
    async fn hears(&self, reach: &Reach, finished: &mut u64) -> Event {
        let next = Command::NextEvent {
            finished: *finished,
        };
        match self.ask(reach, next).await {
            Ok(Outcome::Event { number, event }) => {
                *finished = number;
                event
            }
            other => panic!("no event: {other:?}"),
        }
    }

    async fn media(&self, reach: &Reach, call: MediaCall) -> Result<Outcome, Refusal> {
        self.board.media(&self.who, reach, call).await
    }

    async fn sends(&self, reach: &Reach, session: &str, frame: Frame) {
        let session = session.to_string();
        let sent = self.media(reach, MediaCall::Send { session, frame }).await;
        assert_eq!(sent, Ok(Outcome::Done {}));
    }

    async fn receives(&self, reach: &Reach, session: &str) -> Frame {
        let session = session.to_string();
        match self.media(reach, MediaCall::Next { session }).await {
            Ok(Outcome::Frame(frame)) => frame,
            other => panic!("no frame: {other:?}"),
        }
    }
}

fn text(to: &str, body: &str) -> Command {
    Command::Send {
        to: to.into(),
        subject: None,
        body: body.into(),
        attachments: Vec::new(),
    }
}

fn dial(to: &str) -> Command {
    Command::Dial {
        to: to.into(),
        camera: false,
        microphone: true,
    }
}

fn answer(session: &str) -> Command {
    Command::Answer {
        session: session.into(),
        camera: false,
        microphone: true,
    }
}

fn hangup(session: &str) -> Command {
    let session = session.into();
    Command::Hangup { session }
}

fn frame(track: Track, position: u64, bytes: Vec<u8>) -> Frame {
    Frame {
        track,
        position,
        bytes,
    }
}

/// 20 ms of a tone, as a microphone would bring it: 16 bit, 8000 a second.
fn tone(position: u64) -> Frame {
    let samples = (0..160).flat_map(|at| {
        let second = (position * 160 + at) as f64 / 8000.0;
        let value = (second * 440.0 * std::f64::consts::TAU).sin() * 12000.0;
        (value as i16).to_le_bytes()
    });
    frame(Track::Voice, position, samples.collect())
}

/// Ann calls Bob, and he takes it. Gives the session.
async fn talking(ann: &App, bob: &App, seen: &mut [u64; 2]) -> String {
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let session = ann.session(&calls_bob, dial(BOB)).await;
    let ringing = bob.hears(&calls_me, &mut seen[1]).await;
    let ring = Ring {
        session: session.clone(),
        person: ANN.into(),
        incoming: true,
        camera: false,
        microphone: true,
    };
    assert_eq!(ringing, Event::Ringing(ring.clone()));
    bob.done(&calls_me, answer(&session)).await;
    let ringing = ann.hears(&calls_bob, &mut seen[0]).await;
    let ring = Ring {
        person: BOB.into(),
        incoming: false,
        ..ring
    };
    assert_eq!(ringing, Event::Ringing(ring));
    let answered = ann.hears(&calls_bob, &mut seen[0]).await;
    assert_eq!(answered, Event::Answered(session.clone()));
    session
}

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_call_carries_the_sound_of_both_ends_and_ends_for_both() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let mut seen = [0, 0];
    let session = talking(&ann, &bob, &mut seen).await;

    // One second of sound each way, compared byte for byte.
    let talks = async |app: &App, reach: &Reach| {
        for position in 0..50 {
            app.sends(reach, &session, tone(position)).await;
        }
    };
    let listens = async |app: &App, reach: &Reach| {
        for position in 0..50 {
            assert_eq!(app.receives(reach, &session).await, tone(position));
        }
    };
    tokio::join!(
        talks(&ann, &calls_bob),
        talks(&bob, &calls_me),
        listens(&ann, &calls_bob),
        listens(&bob, &calls_me),
    );

    ann.done(&calls_bob, hangup(&session)).await;
    let ended = bob.hears(&calls_me, &mut seen[1]).await;
    assert_eq!(ended, Event::Ended(session.clone(), None));
    assert_eq!(bob.refused(&calls_me, hangup(&session)).await, Rejected);
    let next = MediaCall::Next {
        session: session.clone(),
    };
    assert_eq!(
        bob.media(&calls_me, next).await.unwrap_err().error,
        Rejected
    );
    // The line is free again for both.
    let mut seen = [seen[0], seen[1]];
    talking(&ann, &bob, &mut seen).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_call_sends_only_what_each_end_opened() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let (calls_bob, calls_me) = (to(Service::Videocall, BOB), me(Service::Videocall));
    let call = Command::Dial {
        to: BOB.into(),
        camera: true,
        microphone: false,
    };
    let session = ann.session(&calls_bob, call).await;
    let Event::Ringing(ring) = bob.hears(&calls_me, &mut 0).await else {
        panic!("it does not ring");
    };
    assert!(ring.camera && !ring.microphone);
    let sends = |track| MediaCall::Send {
        session: session.clone(),
        frame: frame(track, 1, vec![7; 3000]),
    };
    let early = ann.media(&calls_bob, sends(Track::Picture)).await;
    assert_eq!(early.unwrap_err().error, Rejected, "nobody answered yet");
    bob.done(&calls_me, answer(&session)).await;
    let mut seen = 0;
    ann.hears(&calls_bob, &mut seen).await;
    ann.hears(&calls_bob, &mut seen).await;

    for (app, reach, track, open) in [
        (&ann, &calls_bob, Track::Picture, true),
        (&ann, &calls_bob, Track::Voice, false),
        (&ann, &calls_bob, Track::Screen, false),
        (&bob, &calls_me, Track::Voice, true),
        (&bob, &calls_me, Track::Picture, false),
    ] {
        let sent = app.media(reach, sends(track)).await;
        assert_eq!(sent.is_ok(), open, "{track:?}");
    }
    assert_eq!(
        bob.receives(&calls_me, &session).await.track,
        Track::Picture
    );
    assert_eq!(ann.receives(&calls_bob, &session).await.track, Track::Voice);
    let share = Command::ShareScreen {
        session: session.clone(),
    };
    ann.done(&calls_bob, share).await;
    ann.sends(&calls_bob, &session, frame(Track::Screen, 2, vec![1]))
        .await;
    let screen = bob.receives(&calls_me, &session).await;
    assert_eq!(screen, frame(Track::Screen, 2, vec![1]));

    // The largest frame passes and a larger one does not.
    let largest = frame(Track::Picture, 3, vec![9; MAX_FRAME_BYTES]);
    ann.sends(&calls_bob, &session, largest.clone()).await;
    assert_eq!(bob.receives(&calls_me, &session).await, largest);
    let larger = MediaCall::Send {
        session,
        frame: frame(Track::Picture, 4, vec![9; MAX_FRAME_BYTES + 1]),
    };
    let sent = ann.media(&calls_bob, larger).await;
    assert_eq!(sent.unwrap_err().error, Rejected);
}

/// One piece of a film: 4 KiB that say where they belong.
fn piece(position: u64) -> Frame {
    let start = Sha256::digest(position.to_be_bytes());
    let bytes = start.iter().copied().cycle().take(4096).collect();
    frame(Track::Data, position, bytes)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_reaches_two_people_and_one_of_them_pauses_and_goes_back() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    for (one, other) in [(ANN, CAT), (CAT, ANN)] {
        town.meet(one, other);
    }
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("film");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("film");
    let cat = Home::open(folder, CAT, &town, Limits::default()).app("film");
    let (mine, anns) = (me(Service::Streaming), to(Service::Streaming, ANN));
    let subscribe = Command::Subscribe {
        publisher: ANN.into(),
        channel: "film".into(),
    };
    let early = bob.refused(&anns, subscribe.clone()).await;
    assert_eq!(early, Unreachable, "nobody streams yet");
    let channel = "film".to_string();
    let publish = Command::Publish { channel };
    let film = ann.session(&mine, publish.clone()).await;
    assert_eq!(ann.refused(&mine, publish).await, Busy, "one of this name");
    let to_bob = bob.session(&anns, subscribe.clone()).await;
    let to_cat = cat.session(&anns, subscribe).await;

    for position in 0..40 {
        ann.sends(&mine, &film, piece(position)).await;
    }
    for position in 0..40 {
        assert_eq!(bob.receives(&anns, &to_bob).await, piece(position));
        assert_eq!(cat.receives(&anns, &to_cat).await, piece(position));
    }

    let pause = Command::Pause {
        session: to_bob.clone(),
    };
    bob.done(&anns, pause).await;
    for position in 40..60 {
        ann.sends(&mine, &film, piece(position)).await;
    }
    for position in 40..60 {
        assert_eq!(cat.receives(&anns, &to_cat).await, piece(position));
    }
    // Bob goes back to 30, gets what he missed, and then what is new.
    let seek = Command::Seek {
        session: to_bob.clone(),
        position: 30,
    };
    bob.done(&anns, seek).await;
    ann.sends(&mine, &film, piece(60)).await;
    for position in 30..=60 {
        assert_eq!(bob.receives(&anns, &to_bob).await, piece(position));
    }

    // Who receives cannot send, and nobody steers the stream of another.
    let back = MediaCall::Send {
        session: to_bob.clone(),
        frame: piece(1),
    };
    let back = bob.media(&anns, back).await;
    assert_eq!(back.unwrap_err().error, Rejected);
    let pause = Command::Pause {
        session: to_bob.clone(),
    };
    assert_eq!(cat.refused(&anns, pause).await, Rejected);

    let stop = |session: &str| Command::Stop {
        session: session.into(),
    };
    cat.done(&anns, stop(&to_cat)).await;
    ann.done(&mine, stop(&film)).await;
    let ended = bob.hears(&anns, &mut 0).await;
    assert_eq!(ended, Event::Ended(to_bob, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_arrives_and_its_sender_hears_both() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("chat");
    let bobs = Home::open(folder, BOB, &town, Limits::default());
    let bob = bobs.app("chat");
    let (writes_bob, writes_me) = (to(Service::Messaging, BOB), me(Service::Messaging));
    let id = ann.message(&writes_bob, text(BOB, "hello")).await;
    let mut heard = 0;
    let delivered = ann.hears(&writes_bob, &mut heard).await;
    assert_eq!(delivered, Event::Delivered(id.clone()));

    // An app that ends before it is done with the message leaves it for the
    // next one, and Ann does not hear `read`.
    let got = bob.hears(&writes_me, &mut 0).await;
    let Event::Received(message) = &got else {
        panic!("{got:?}");
    };
    assert_eq!((&message.id, &*message.body), (&id, "hello"));
    assert_eq!((&*message.sender, &message.subject), (ANN, &None));
    bobs.board.launch_ended(&bob.who.launch);
    let bob = bobs.launch("chat", "2");
    let mut seen = 0;
    assert_eq!(bob.hears(&writes_me, &mut seen).await, got);
    // It asks for the next one: it is done with this one.
    let waits = tokio::spawn({
        let (bob, writes_me) = (bob.clone(), writes_me.clone());
        async move { bob.hears(&writes_me, &mut seen).await }
    });
    let read = ann.hears(&writes_bob, &mut heard).await;
    assert_eq!(read, Event::Read(id));
    let second = ann.message(&writes_bob, text(BOB, "again")).await;
    let Event::Received(message) = waits.await.unwrap() else {
        panic!("no message");
    };
    assert_eq!((message.id, &*message.body), (second, "again"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_email_is_answered_by_its_id() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("mail");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("mail");
    let mine = me(Service::Email);
    let email = |subject: Option<&str>, attachment: &str| Command::Send {
        to: BOB.into(),
        subject: subject.map(str::to_string),
        body: "Come on Friday.".into(),
        attachments: vec![attachment.into()],
    };
    let plan = "localhost://WebSpaces/plan.txt";
    let writes_bob = to(Service::Email, BOB);
    let id = ann.message(&writes_bob, email(Some("Friday"), plan)).await;
    for odd in [
        email(None, plan),
        email(Some("Friday"), "localhost://Users/self/secret"),
        email(Some("one\ntwo"), plan),
    ] {
        assert_eq!(ann.refused(&writes_bob, odd).await, Rejected);
    }
    let Event::Received(got) = bob.hears(&mine, &mut 0).await else {
        panic!("no email");
    };
    assert_eq!((&got.id, got.subject.as_deref()), (&id, Some("Friday")));
    assert_eq!(got.attachments, [plan]);
    let reply = |message: &str| Command::Reply {
        message: message.into(),
        body: "I will.".into(),
    };
    // The right to receive email is not the right to answer Ann.
    assert_eq!(bob.refused(&mine, reply(&id)).await, NoCapability);
    let writes_ann = to(Service::Email, ANN);
    assert_eq!(bob.refused(&writes_ann, reply("other")).await, Rejected);
    let answer = bob.message(&writes_ann, reply(&id)).await;
    let mut heard = 0;
    let got = loop {
        match ann.hears(&mine, &mut heard).await {
            Event::Received(got) => break got,
            Event::Delivered(delivered) => assert_eq!(delivered, id),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!((got.id, got.answers), (answer, Some(id)));
    assert_eq!(got.subject.as_deref(), Some("Re: Friday"));
}

// -- one test for each error ------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_when_the_other_home_does_not_run_or_goes_away() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let calls_bob = to(Service::Voicecall, BOB);
    assert_eq!(ann.refused(&calls_bob, dial(BOB)).await, Unreachable);
    let writes_bob = to(Service::Messaging, BOB);
    let sent = ann.refused(&writes_bob, text(BOB, "hi")).await;
    assert_eq!(sent, Unreachable);

    let bobs = Home::open(folder, BOB, &town, Limits::default());
    let mut seen = [0, 0];
    let session = talking(&ann, &bobs.app("talk"), &mut seen).await;
    // The way for frames stands at both ends once a frame has passed.
    ann.sends(&calls_bob, &session, tone(0)).await;
    let calls_me = me(Service::Voicecall);
    bobs.app("talk").receives(&calls_me, &session).await;
    // Bob's Home is gone without a word.
    bobs.board.person_away(BOB);
    let ended = ann.hears(&calls_bob, &mut seen[0]).await;
    assert_eq!(ended, Event::Ended(session, Some(Unreachable)));
    assert_eq!(ann.refused(&calls_bob, dial(BOB)).await, Unreachable);
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_when_somebody_is_in_a_call_or_has_no_room() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    for (one, other) in [(BOB, CAT), (CAT, BOB)] {
        town.meet(one, other);
    }
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let cat = Home::open(folder, CAT, &town, Limits::default()).app("talk");
    let calls_bob = to(Service::Voicecall, BOB);
    talking(&ann, &bob, &mut [0, 0]).await;
    // Bob talks: Cat gets a session, and hears why nothing comes of it.
    let session = cat.session(&calls_bob, dial(BOB)).await;
    let heard = cat.hears(&calls_bob, &mut 0).await;
    assert_eq!(heard, Event::Busy(session));
    // Bob's own line is taken too, also for a video call.
    let calls_cat = to(Service::Videocall, CAT);
    assert_eq!(bob.refused(&calls_cat, dial(CAT)).await, Busy);

    let writes_bob = to(Service::Messaging, BOB);
    for number in 0..64 {
        ann.message(&writes_bob, text(BOB, &number.to_string()))
            .await;
    }
    assert_eq!(ann.refused(&writes_bob, text(BOB, "65")).await, Busy);
    // Nothing gave way for it: the first one is still the first.
    let Event::Received(first) = bob.hears(&me(Service::Messaging), &mut 0).await else {
        panic!("no message");
    };
    assert_eq!(first.body, "0");
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_when_an_app_starts_too_much_in_one_minute() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let limits = Limits {
        per_minute: 2,
        ..Limits::default()
    };
    let anns = Home::open(folder, ANN, &town, limits);
    let _bob = Home::open(folder, BOB, &town, limits);
    let writes_bob = to(Service::Messaging, BOB);
    anns.app("chat").message(&writes_bob, text(BOB, "1")).await;
    anns.app("other").message(&writes_bob, text(BOB, "2")).await;
    // For all apps of a person together, so more apps send no more.
    let third = anns.app("third").ask(&writes_bob, text(BOB, "3")).await;
    assert_eq!(third.unwrap_err().error, Busy);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_when_they_are_no_contacts_or_the_call_is_turned_down() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let calls_cat = to(Service::Voicecall, CAT);
    assert_eq!(ann.refused(&calls_cat, dial(CAT)).await, Rejected);
    let calls_ann = to(Service::Voicecall, ANN);
    let herself = ann.refused(&calls_ann, dial(ANN)).await;
    assert_eq!(herself, Rejected, "nobody calls themselves");

    let session = ann.session(&calls_bob, dial(BOB)).await;
    bob.hears(&calls_me, &mut 0).await;
    bob.done(&calls_me, hangup(&session)).await;
    let mut seen = 0;
    ann.hears(&calls_bob, &mut seen).await;
    let ended = ann.hears(&calls_bob, &mut seen).await;
    assert_eq!(ended, Event::Ended(session, Some(Rejected)));

    // Bob removes Ann. Her Home does not know that yet, and his says no.
    town.part(BOB, ANN);
    assert_eq!(ann.refused(&calls_bob, dial(BOB)).await, Rejected);
    // A verb of another service, and a voice call with a picture.
    let camera = Command::Dial {
        to: BOB.into(),
        camera: true,
        microphone: true,
    };
    town.meet(BOB, ANN);
    assert_eq!(ann.refused(&calls_bob, camera).await, Rejected);
    let writes_bob = to(Service::Messaging, BOB);
    assert_eq!(ann.refused(&writes_bob, dial(BOB)).await, Rejected);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_when_a_home_speaks_with_a_wrong_key() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("chat");
    // This Home says it is Ann's and has another key.
    let folk = Arc::new(Folk {
        own: ANN.into(),
        key: "key of somebody".into(),
        town: town.clone(),
    });
    let module: Arc<dyn Module> = Arc::new(SameComputer::new(folder.clone(), folk.clone()));
    let modules = Service::ALL.map(|service| (service, module.clone()));
    let not_ann = Home::with(ANN, Limits::default(), folk, modules.into()).app("chat");
    let writes_bob = to(Service::Messaging, BOB);
    let sent = not_ann.refused(&writes_bob, text(BOB, "I am Ann")).await;
    assert_eq!(sent, Rejected);
    // Bob's Home finds out that this is not Ann before it says anything.
    let writes_ann = to(Service::Messaging, ANN);
    let sent = bob.refused(&writes_ann, text(ANN, "a secret")).await;
    assert_eq!(sent, Unreachable);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_capability_when_the_right_is_for_something_else() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let calls_cat = to(Service::Voicecall, CAT);
    for reach in [&calls_cat, &calls_me] {
        assert_eq!(ann.refused(reach, dial(BOB)).await, NoCapability);
    }
    let session = ann.session(&calls_bob, dial(BOB)).await;
    bob.hears(&calls_me, &mut 0).await;
    let calls_ann = to(Service::Voicecall, ANN);
    let taken = bob.refused(&calls_ann, answer(&session)).await;
    assert_eq!(taken, NoCapability, "to call Ann is not to take her call");
    bob.done(&calls_me, answer(&session)).await;
    // The other service's right and the other direction's right do not hold a
    // call open, and neither do they send a frame.
    for reach in [&calls_cat, &calls_me] {
        assert_eq!(ann.refused(reach, hangup(&session)).await, NoCapability);
        let sends = MediaCall::Send {
            session: session.clone(),
            frame: tone(0),
        };
        let sent = ann.media(reach, sends).await;
        assert_eq!(sent.unwrap_err().error, NoCapability);
    }
    let publish = Command::Publish {
        channel: "film".into(),
    };
    let anothers = to(Service::Streaming, BOB);
    assert_eq!(ann.refused(&anothers, publish).await, NoCapability);
}

#[tokio::test(flavor = "multi_thread")]
async fn carrier_offline_when_the_service_has_no_module_that_runs() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let _bob = Home::open(folder, BOB, &town, Limits::default());
    // Ann's owner chose a module for messages, and none for calls.
    let folk = folk(ANN, &town);
    let module: Arc<dyn Module> = Arc::new(SameComputer::new(folder.clone(), folk.clone()));
    let modules = BTreeMap::from([(Service::Messaging, module.clone())]);
    let ann = Home::with(ANN, Limits::default(), folk, modules).app("talk");
    let calls_bob = to(Service::Voicecall, BOB);
    assert_eq!(ann.refused(&calls_bob, dial(BOB)).await, CarrierOffline);
    let next = Command::NextEvent { finished: 0 };
    assert_eq!(ann.refused(&calls_bob, next).await, CarrierOffline);
    let writes_bob = to(Service::Messaging, BOB);
    ann.message(&writes_bob, text(BOB, "hello")).await;
    // And then the module of Ann's Home stops.
    module.away(ANN);
    let sent = ann.refused(&writes_bob, text(BOB, "hello?")).await;
    assert_eq!(sent, CarrierOffline);
}

/// A module of somebody else, with its own idea of what can go wrong.
struct Odd {
    says: CommandError,
    /// Where it brings what comes in.
    home: Mutex<Option<Weak<dyn Receiver>>>,
}

impl Odd {
    fn new(says: CommandError) -> Arc<Self> {
        let home = Mutex::default();
        Arc::new(Self { says, home })
    }
}

impl Module for Odd {
    fn here(&self, _: &str, home: Weak<dyn Receiver>) -> Result<(), CommandError> {
        *self.home.lock().unwrap() = Some(home);
        Ok(())
    }
    fn online(&self, _: &str) -> bool {
        true
    }
    fn away(&self, _: &str) {}
    fn signal<'a>(&'a self, _: &'a str, _: &'a str, signal: Signal) -> Carrying<'a> {
        let answer = match signal {
            Signal::Message { .. } => Err(self.says),
            _ => Ok(Carried::OnItsWay),
        };
        Box::pin(async move { answer })
    }
    fn open(&self, _: &str, _: &str, _: &str) {}
    fn frame(&self, _: &str, _: &str, _: &str, _: &Frame) {}
    fn close(&self, _: &str, _: &str, _: &str) {}
    fn cut(&self, _: &str, _: &str) {}
}

/// The same error reads the same, whoever carries the call.
#[tokio::test]
async fn an_app_cannot_tell_from_an_error_which_module_carries_it() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("chat");
    let writes_bob = to(Service::Messaging, BOB);
    let here = ann.ask(&writes_bob, text(BOB, "hi")).await.unwrap_err();
    assert_eq!(here.error, Unreachable);
    for error in CommandError::ALL {
        let folk = folk(ANN, &town);
        let odd: Arc<dyn Module> = Odd::new(error);
        let modules = BTreeMap::from([(Service::Messaging, odd)]);
        let ann = Home::with(ANN, Limits::default(), folk, modules).app("chat");
        let elsewhere = ann.ask(&writes_bob, text(BOB, "hi")).await.unwrap_err();
        assert_eq!(elsewhere, Refusal::from(error));
        assert!(error != Unreachable || elsewhere == here);
    }
}

/// Home asks its own list of contacts, whatever a module says about who speaks.
#[tokio::test]
async fn a_module_cannot_bring_somebody_who_is_no_contact() {
    let town = Town::new();
    let odd = Odd::new(Unreachable);
    let module: Arc<dyn Module> = odd.clone();
    let modules = Service::ALL.map(|service| (service, module.clone()));
    let bob = Home::with(BOB, Limits::default(), folk(BOB, &town), modules.into());
    let home = odd.home.lock().unwrap().clone().unwrap().upgrade().unwrap();
    let message = |id: &str| Signal::Message {
        id: id.into(),
        service: Service::Messaging,
        subject: None,
        body: "hi".into(),
        attachments: Vec::new(),
        answers: None,
    };
    for (from, to) in [(CAT, BOB), (BOB, BOB), (ANN, CAT)] {
        let taken = home.signal(from, to, message("m-1"));
        assert_eq!(taken, Err(Rejected), "{from} to {to}");
    }
    assert_eq!(home.signal(ANN, BOB, message("m-2")), Ok(()));
    let got = bob.app("chat").hears(&me(Service::Messaging), &mut 0).await;
    assert!(matches!(got, Event::Received(message) if message.id == "m-2"));
}

/// Removes a contact right after Home was told that they are one.
struct Leaving {
    folk: Arc<Folk>,
    then: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl People for Leaving {
    fn know_each_other(&self, me: &str, other: &str) -> bool {
        let known = self.folk.know_each_other(me, other);
        let then = self.then.lock().unwrap().take();
        if let Some(then) = then {
            then();
        }
        known
    }
    fn sign(&self, me: &str, words: &[u8]) -> Option<String> {
        self.folk.sign(me, words)
    }
    fn signed_by(&self, me: &str, other: &str, words: &[u8], signed: &str) -> bool {
        self.folk.signed_by(me, other, words, signed)
    }
}

/// The removal comes between the look at the contacts and the new session.
#[tokio::test]
async fn nothing_opens_with_a_contact_who_is_removed_at_that_moment() {
    let town = Town::new();
    let folk = folk(BOB, &town);
    let then = Mutex::default();
    let people = Arc::new(Leaving { folk, then });
    let odd = Odd::new(Unreachable);
    let module: Arc<dyn Module> = odd.clone();
    let modules = Service::ALL.map(|service| (service, module.clone()));
    let board = Switchboard::new(people.clone(), modules.into(), Limits::default());
    board.person_here(BOB);
    let home = odd.home.lock().unwrap().clone().unwrap().upgrade().unwrap();
    let person = BOB.to_string();
    let bobs = Home { board, person };
    let bob = bobs.app("talk");
    let channel = "film".to_string();
    let publish = Command::Publish { channel };
    bob.session(&me(Service::Streaming), publish).await;
    let leaves = || {
        town.meet(BOB, ANN);
        let (town, board) = (town.clone(), bobs.board.clone());
        *people.then.lock().unwrap() = Some(Box::new(move || {
            town.part(BOB, ANN);
            board.parted(BOB, ANN);
        }));
    };

    let session = "s-1".to_string();
    let ring = Signal::Ring {
        session: session.clone(),
        service: Service::Voicecall,
        camera: false,
        microphone: true,
    };
    let channel = "film".to_string();
    let subscribe = Signal::Subscribe { session, channel };
    for signal in [ring, subscribe] {
        leaves();
        assert_eq!(home.signal(ANN, BOB, signal), Err(Rejected));
    }
    let subscribe = Command::Subscribe {
        publisher: ANN.into(),
        channel: "film".into(),
    };
    leaves();
    let calls_ann = to(Service::Voicecall, ANN);
    assert_eq!(bob.refused(&calls_ann, dial(ANN)).await, Rejected);
    leaves();
    let anns = to(Service::Streaming, ANN);
    assert_eq!(bob.refused(&anns, subscribe).await, Rejected);

    // Nothing of it is left: Bob's line is free, and his stream has no listener.
    town.meet(BOB, ANN);
    let session = "s-1".to_string();
    let pause = home.signal(ANN, BOB, Signal::Pause { session });
    assert_eq!(pause, Err(Rejected));
    bob.session(&calls_ann, dial(ANN)).await;
}

/// The caller gives up while an app is being told that it rings.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_was_told_of_a_ring_hears_of_its_end() {
    let town = Town::new();
    let odd = Odd::new(Unreachable);
    let module: Arc<dyn Module> = odd.clone();
    let modules = Service::ALL.map(|service| (service, module.clone()));
    let bob = Home::with(BOB, QUICK, folk(BOB, &town), modules.into()).app("talk");
    let home = odd.home.lock().unwrap().clone().unwrap().upgrade().unwrap();
    let calls_me = me(Service::Voicecall);
    let last = "s-last".to_string();
    let caller = std::thread::spawn({
        let last = last.clone();
        move || {
            let ring = |session: &str| Signal::Ring {
                session: session.into(),
                service: Service::Voicecall,
                camera: false,
                microphone: true,
            };
            for round in 0..20_000 {
                let session = format!("s-{round}");
                home.signal(ANN, BOB, ring(&session)).unwrap();
                let why = None;
                home.signal(ANN, BOB, Signal::End { session, why }).unwrap();
            }
            home.signal(ANN, BOB, ring(&last)).unwrap();
        }
    });
    let mut seen = 0;
    loop {
        let Event::Ringing(ring) = bob.hears(&calls_me, &mut seen).await else {
            panic!("the end of a call that did not ring");
        };
        if ring.session == last {
            break;
        }
        let ended = bob.hears(&calls_me, &mut seen).await;
        assert_eq!(ended, Event::Ended(ring.session, None));
    }
    caller.join().unwrap();
}

// -- what holds beside the errors --------------------------------------------

/// Bob removes Ann while they talk and hear each other's streams.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_and_the_streams_end_when_a_contact_is_removed() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    for (one, other) in [(BOB, CAT), (CAT, BOB)] {
        town.meet(one, other);
    }
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bobs = Home::open(folder, BOB, &town, Limits::default());
    let bob = bobs.app("talk");
    let cat = Home::open(folder, CAT, &town, Limits::default()).app("talk");
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let (mine, anns) = (me(Service::Streaming), to(Service::Streaming, ANN));
    let bobs_film = to(Service::Streaming, BOB);
    let mut seen = [0, 0];
    let call = talking(&ann, &bob, &mut seen).await;
    let channel = "film".to_string();
    let publish = Command::Publish { channel };
    let subscribe = |publisher: &str| Command::Subscribe {
        publisher: publisher.into(),
        channel: "film".into(),
    };
    let from_ann = ann.session(&mine, publish.clone()).await;
    let from_bob = bob.session(&mine, publish).await;
    let at_ann = ann.session(&bobs_film, subscribe(BOB)).await;
    let at_bob = bob.session(&anns, subscribe(ANN)).await;
    let at_cat = cat.session(&bobs_film, subscribe(BOB)).await;
    // Every way stands once something has passed.
    ann.sends(&calls_bob, &call, tone(0)).await;
    bob.receives(&calls_me, &call).await;
    bob.sends(&calls_me, &call, tone(0)).await;
    ann.receives(&calls_bob, &call).await;
    ann.sends(&mine, &from_ann, piece(0)).await;
    bob.receives(&anns, &at_bob).await;
    bob.sends(&mine, &from_bob, piece(0)).await;
    ann.receives(&bobs_film, &at_ann).await;
    cat.receives(&bobs_film, &at_cat).await;

    town.part(BOB, ANN);
    bobs.board.parted(BOB, ANN);
    // Bob hears and sends nothing more, whatever Ann's Home does.
    for (reach, session) in [(&calls_me, &call), (&anns, &at_bob)] {
        let session = session.clone();
        let next = bob.media(reach, MediaCall::Next { session }).await;
        assert_eq!(next.unwrap_err().error, Rejected);
    }
    let (session, frame) = (call.clone(), tone(1));
    let sent = bob.media(&calls_me, MediaCall::Send { session, frame });
    assert_eq!(sent.await.unwrap_err().error, Rejected);
    let ended = bob.hears(&calls_me, &mut seen[1]).await;
    assert_eq!(ended, Event::Ended(call.clone(), None));
    let ended = bob.hears(&anns, &mut 0).await;
    assert_eq!(ended, Event::Ended(at_bob, None));
    // Ann's Home finds out too, so her line is free.
    let ended = ann.hears(&calls_bob, &mut seen[0]).await;
    assert_eq!(ended, Event::Ended(call, Some(Unreachable)));
    let ended = ann.hears(&bobs_film, &mut 0).await;
    assert_eq!(ended, Event::Ended(at_ann, Some(Unreachable)));

    // Cat still gets the stream, and Bob's line is free for her call.
    bob.sends(&mine, &from_bob, piece(1)).await;
    assert_eq!(cat.receives(&bobs_film, &at_cat).await, piece(1));
    let call = cat.session(&calls_bob, dial(BOB)).await;
    let ringing = bob.hears(&calls_me, &mut seen[1]).await;
    assert!(matches!(ringing, Event::Ringing(ring) if ring.session == call));
    // A call that only rings ends as well.
    town.part(BOB, CAT);
    bobs.board.parted(BOB, CAT);
    let ended = bob.hears(&calls_me, &mut seen[1]).await;
    assert_eq!(ended, Event::Ended(call.clone(), None));
    assert_eq!(bob.refused(&calls_me, answer(&call)).await, Rejected);
}

/// Holds the task that carries frames while it checks who answered.
struct Held {
    checks: mpsc::Sender<()>,
    go_on_at: Mutex<mpsc::Receiver<()>>,
}

impl People for Held {
    fn know_each_other(&self, _: &str, _: &str) -> bool {
        true
    }
    fn sign(&self, _: &str, _: &[u8]) -> Option<String> {
        Some("signed".into())
    }
    fn signed_by(&self, _: &str, _: &str, _: &[u8], _: &str) -> bool {
        self.checks.send(()).unwrap();
        self.go_on_at.lock().unwrap().recv().is_ok()
    }
}

struct Nobody;

impl Receiver for Nobody {
    fn signal(&self, _: &str, _: &str, _: Signal) -> Result<(), CommandError> {
        Err(Rejected)
    }
    fn frame(&self, _: &str, _: &str, _: &str, _: Frame) {}
    fn lost(&self, _: &str, _: &str, _: &str) {}
}

/// The other end of one way for frames. Gives all its answers at once, so the
/// task there never has to wait for them, and returns what came at the end.
fn other_end(door: UnixListener) -> Vec<u8> {
    let (mut stream, _) = door.accept().unwrap();
    // A way that does not end is a red test, not one that hangs.
    let most = Some(Duration::from_secs(10));
    stream.set_read_timeout(most).unwrap();
    let record = |stream: &mut UnixStream| {
        let mut length = [0; 4];
        stream.read_exact(&mut length).unwrap();
        let mut record = vec![0; u32::from_be_bytes(length) as usize];
        stream.read_exact(&mut record).unwrap();
    };
    record(&mut stream);
    let mut answers = Vec::new();
    for answer in [r#"{"Ok":{"once":"1","signature":"s"}}"#, r#""taken""#] {
        answers.extend((answer.len() as u32).to_be_bytes());
        answers.extend(answer.as_bytes());
    }
    stream.write_all(&answers).unwrap();
    record(&mut stream);
    let mut last = Vec::new();
    stream.read_to_end(&mut last).unwrap();
    last
}

/// The task is at work at the moment when its way ends, not waiting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_way_that_is_cut_while_its_task_works_never_ends_as_a_closed_one() {
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().join("m");
    let (checks, checking) = mpsc::channel();
    let (go_on, held) = mpsc::channel();
    let go_on_at = Mutex::new(held);
    let people = Arc::new(Held { checks, go_on_at });
    let module = SameComputer::new(folder.clone(), people);
    module.here(BOB, Weak::<Nobody>::new()).unwrap();
    let name = hex::encode(&Sha256::digest(ANN)[..10]);
    let door = UnixListener::bind(folder.join(format!("{name}f"))).unwrap();
    type Ending = fn(&SameComputer, &str, &str, &str);
    let endings: [(Ending, &[u8]); 2] = [
        // Closed as it should be: the last word arrives.
        (
            |module, from, to, id| module.close(from, to, id),
            &[u8::MAX],
        ),
        (|module, from, to, _| module.cut(from, to), &[]),
    ];
    for (end, last) in endings {
        let door = door.try_clone().unwrap();
        let other = std::thread::spawn(move || other_end(door));
        module.open(BOB, ANN, "s-1");
        checking.recv().unwrap();
        end(&module, BOB, ANN, "s-1");
        go_on.send(()).unwrap();
        assert_eq!(other.join().unwrap(), last);
    }
}

/// Notes what a module brings.
struct Notes(mpsc::Sender<String>);

impl Receiver for Notes {
    fn signal(&self, _: &str, _: &str, _: Signal) -> Result<(), CommandError> {
        Err(Rejected)
    }
    fn frame(&self, from: &str, _: &str, session: &str, frame: Frame) {
        let position = frame.position;
        let _ = self.0.send(format!("{from} {session} {position}"));
    }
    fn lost(&self, _: &str, other: &str, session: &str) {
        let _ = self.0.send(format!("{other} {session} lost"));
    }
}

/// Bob only receives, and his Home alone ends it: also a way whose session it
/// never knew.
#[tokio::test(flavor = "multi_thread")]
async fn the_ways_that_a_removed_contact_opened_end_too() {
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().join("m");
    let town = Town::new();
    for (one, other) in [(BOB, CAT), (CAT, BOB)] {
        town.meet(one, other);
    }
    let [ann, bob, cat] = [ANN, BOB, CAT].map(|person| {
        let module = SameComputer::new(folder.clone(), folk(person, &town));
        let (notes, heard) = mpsc::channel();
        let home: Arc<dyn Receiver> = Arc::new(Notes(notes));
        module.here(person, Arc::downgrade(&home)).unwrap();
        (module, home, heard)
    });
    let hears = |heard: &mpsc::Receiver<String>, most: usize| -> BTreeSet<String> {
        let next = |_| heard.recv_timeout(Duration::from_secs(10)).unwrap();
        (0..most).map(next).collect()
    };
    ann.0.frame(ANN, BOB, "s-1", &piece(0));
    ann.0.frame(ANN, BOB, "s-2", &piece(0));
    cat.0.frame(CAT, BOB, "s-3", &piece(0));
    let all = [(ANN, 1), (ANN, 2), (CAT, 3)].map(|(who, at)| format!("{who} s-{at} 0"));
    assert_eq!(hears(&bob.2, 3), all.into());

    town.part(BOB, ANN);
    bob.0.cut(BOB, ANN);
    let lost = |other: &str| [1, 2].map(|at| format!("{other} s-{at} lost")).into();
    assert_eq!(hears(&ann.2, 2), lost(BOB));
    assert_eq!(hears(&bob.2, 2), lost(ANN));
    // Cat's way goes on.
    cat.0.frame(CAT, BOB, "s-3", &piece(1));
    assert_eq!(hears(&bob.2, 1), [format!("{CAT} s-3 1")].into());
    assert!(cat.2.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_nobody_takes_ends_by_itself_and_frees_both_lines() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, QUICK).app("talk");
    let bob = Home::open(folder, BOB, &town, QUICK).app("talk");
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let session = ann.session(&calls_bob, dial(BOB)).await;
    let mut seen = [0, 0];
    ann.hears(&calls_bob, &mut seen[0]).await;
    bob.hears(&calls_me, &mut seen[1]).await;
    let heard = ann.hears(&calls_bob, &mut seen[0]).await;
    assert_eq!(heard, Event::NoAnswer(session.clone()));
    let heard = bob.hears(&calls_me, &mut seen[1]).await;
    assert_eq!(heard, Event::Ended(session.clone(), None));
    assert_eq!(bob.refused(&calls_me, answer(&session)).await, Rejected);
    talking(&ann, &bob, &mut seen).await;
}

/// The queue for frames is full to the brim, and the hang-up passes it.
#[tokio::test(flavor = "multi_thread")]
async fn control_does_not_wait_for_media() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let mut seen = [0, 0];
    let session = talking(&ann, &bob, &mut seen).await;
    let long = |position| frame(Track::Voice, position, vec![1; MAX_FRAME_BYTES]);
    let began = Instant::now();
    for position in 0..2000 {
        ann.sends(&calls_bob, &session, long(position)).await;
    }
    // Bob takes no frame. Nothing waited for him, and the oldest were lost.
    ann.done(&calls_bob, hangup(&session)).await;
    let heard = bob.hears(&calls_me, &mut seen[1]).await;
    assert_eq!(heard, Event::Ended(session, None));
    assert!(began.elapsed() < Duration::from_secs(5), "{began:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_listener_loses_frames_and_can_see_it() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let session = talking(&ann, &bob, &mut [0, 0]).await;
    // Far more than what can be on its way.
    for position in 0..5000 {
        ann.sends(&calls_bob, &session, tone(position)).await;
    }
    let (mut last, mut got) = (None, 0);
    for position in 5000.. {
        ann.sends(&calls_bob, &session, tone(position)).await;
        let frame = bob.receives(&calls_me, &session).await;
        assert_eq!(frame, tone(frame.position), "what comes is whole");
        assert!(last < Some(frame.position), "and in order");
        last = Some(frame.position);
        got += 1;
        if frame.position >= 5000 {
            break;
        }
    }
    assert!(got < 5000, "{got}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_ends_ends_its_call_and_its_stream() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let anns = Home::open(folder, ANN, &town, Limits::default());
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let ann = anns.app("talk");
    let (mine, anns_streams) = (me(Service::Streaming), to(Service::Streaming, ANN));
    let mut seen = [0, 0];
    let call = talking(&ann, &bob, &mut seen).await;
    let channel = "film".to_string();
    let film = Command::Publish {
        channel: channel.clone(),
    };
    ann.session(&mine, film).await;
    let publisher = ANN.to_string();
    let subscribe = Command::Subscribe { publisher, channel };
    let film = bob.session(&anns_streams, subscribe).await;
    anns.board.launch_ended(&ann.who.launch);
    let heard = bob.hears(&me(Service::Voicecall), &mut seen[1]).await;
    assert_eq!(heard, Event::Ended(call, None));
    let heard = bob.hears(&anns_streams, &mut 0).await;
    assert_eq!(heard, Event::Ended(film, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_home_that_stops_says_so_and_is_reached_by_nobody() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let anns = Home::open(folder, ANN, &town, Limits::default());
    let bob = Home::open(folder, BOB, &town, Limits::default()).app("talk");
    let mut seen = [0, 0];
    let call = talking(&anns.app("talk"), &bob, &mut seen).await;
    anns.board.stop().await;
    let heard = bob.hears(&me(Service::Voicecall), &mut seen[1]).await;
    assert_eq!(heard, Event::Ended(call, None), "said, and not found out");
    let calls_ann = to(Service::Voicecall, ANN);
    assert_eq!(bob.refused(&calls_ann, dial(ANN)).await, Unreachable);
}

/// The app that rang is closed. The next one rings, and takes the call.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_rings_on_in_the_next_app() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bobs = Home::open(folder, BOB, &town, Limits::default());
    let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
    let session = ann.session(&calls_bob, dial(BOB)).await;
    let (first, next) = (bobs.app("first"), bobs.app("next"));
    let mut seen = 0;
    let rang = first.hears(&calls_me, &mut seen).await;
    let mut waits = std::pin::pin!(first.hears(&calls_me, &mut seen));
    tokio::select! {
        biased;
        early = &mut waits => panic!("nothing has come: {early:?}"),
        () = std::future::ready(()) => {}
    }
    bobs.board.launch_ended(&first.who.launch);
    let mut seen = 0;
    assert_eq!(next.hears(&calls_me, &mut seen).await, rang);
    next.done(&calls_me, answer(&session)).await;
    ann.done(&calls_bob, hangup(&session)).await;
    let ended = next.hears(&calls_me, &mut seen).await;
    assert_eq!(ended, Event::Ended(session, None));
}

/// An app loses one right and goes on with the others. What it held under that
/// right is free for the next app.
#[tokio::test(flavor = "multi_thread")]
async fn a_right_that_ends_ends_only_what_was_under_it() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("talk");
    let bobs = Home::open(folder, BOB, &town, Limits::default());
    let (first, next) = (bobs.app("first"), bobs.app("next"));
    let (calls_me, writes_me) = (me(Service::Voicecall), me(Service::Messaging));
    let (mine, bobs_streams) = (me(Service::Streaming), to(Service::Streaming, BOB));
    let channel = "film".to_string();
    let publish = Command::Publish {
        channel: channel.clone(),
    };
    let film = first.session(&mine, publish).await;
    let publisher = BOB.to_string();
    let subscribe = Command::Subscribe { publisher, channel };
    let watched = ann.session(&bobs_streams, subscribe).await;
    ann.message(&to(Service::Messaging, BOB), text(BOB, "hello"))
        .await;
    let written = first.hears(&writes_me, &mut 0).await;
    let rang = ann.session(&to(Service::Voicecall, BOB), dial(BOB)).await;
    let ring = first.hears(&calls_me, &mut 0).await;

    // It rings elsewhere. The message and the stream stay where they are.
    bobs.board.right_ended(&first.who.launch, &calls_me);
    let mut seen = 0;
    assert_eq!(next.hears(&calls_me, &mut seen).await, ring);
    next.done(&calls_me, answer(&rang)).await;
    assert_eq!(first.hears(&writes_me, &mut 0).await, written);
    first.sends(&mine, &film, tone(1)).await;
    assert_eq!(ann.receives(&bobs_streams, &watched).await, tone(1));

    bobs.board.right_ended(&first.who.launch, &writes_me);
    assert_eq!(next.hears(&writes_me, &mut 0).await, written);
    // Another app's call is not under this launch's right.
    bobs.board.right_ended(&first.who.launch, &calls_me);
    next.sends(&calls_me, &rang, tone(2)).await;

    bobs.board.right_ended(&first.who.launch, &mine);
    let ended = ann.hears(&bobs_streams, &mut 0).await;
    assert_eq!(ended, Event::Ended(watched, None));
    bobs.board.right_ended(&next.who.launch, &calls_me);
    let calls_bob = to(Service::Voicecall, BOB);
    let mut seen = 0;
    while ann.hears(&calls_bob, &mut seen).await != Event::Ended(rang.clone(), None) {}
}

/// An event belongs to one app of a person, and a new wait ends the old one.
#[tokio::test(flavor = "multi_thread")]
async fn one_app_gets_an_event_and_one_wait_is_open() {
    let folder = tempfile::tempdir().unwrap();
    let folder = &folder.path().join("m");
    let town = Town::new();
    let ann = Home::open(folder, ANN, &town, Limits::default()).app("chat");
    let bobs = Home::open(folder, BOB, &town, QUICK);
    let (one, other) = (bobs.app("one"), bobs.app("other"));
    let (writes_bob, writes_me) = (to(Service::Messaging, BOB), me(Service::Messaging));
    ann.message(&writes_bob, text(BOB, "1")).await;
    let next = Command::NextEvent { finished: 0 };
    let first = one.ask(&writes_me, next.clone()).await.unwrap();
    // The other app waits, and gets the second message, not the first.
    let waits = tokio::spawn({
        let (other, writes_me) = (other.clone(), writes_me.clone());
        async move { other.hears(&writes_me, &mut 0).await }
    });
    ann.message(&writes_bob, text(BOB, "2")).await;
    let Event::Received(second) = waits.await.unwrap() else {
        panic!("no message");
    };
    assert_eq!(second.body, "2");
    assert_eq!(one.ask(&writes_me, next.clone()).await.unwrap(), first);

    let third = bobs.app("third");
    let mut old = std::pin::pin!(third.ask(&writes_me, next.clone()));
    tokio::select! {
        biased;
        early = &mut old => panic!("nothing has come: {early:?}"),
        () = std::future::ready(()) => {}
    }
    let new = third.ask(&writes_me, next);
    let sends = ann.message(&writes_bob, text(BOB, "3"));
    let (old, new, _) = tokio::join!(old, new, sends);
    assert_eq!(old.unwrap_err().error, Busy);
    let Ok(Outcome::Event { event, .. }) = new else {
        panic!("{new:?}");
    };
    assert!(matches!(event, Event::Received(message) if message.body == "3"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_others_can_read_is_not_used() {
    use std::os::unix::fs::PermissionsExt as _;
    let folder = tempfile::tempdir().unwrap();
    let open = folder.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let link = folder.path().join("link");
    std::os::unix::fs::symlink(folder.path(), &link).unwrap();
    let town = Town::new();
    for folder in [&open, &link] {
        let ann = Home::open(folder, ANN, &town, Limits::default()).app("chat");
        let writes_bob = to(Service::Messaging, BOB);
        let sent = ann.refused(&writes_bob, text(BOB, "hi")).await;
        assert_eq!(sent, CarrierOffline);
    }
    // A Home that ended badly leaves its doors. The next one opens them again.
    let private = folder.path().join("m");
    let first = Home::open(&private, BOB, &town, Limits::default());
    std::mem::forget(first.board.clone());
    let second = Home::open(&private, BOB, &town, Limits::default()).app("chat");
    let writes_ann = to(Service::Messaging, ANN);
    let sent = second.refused(&writes_ann, text(ANN, "hi")).await;
    assert_eq!(sent, CarrierOffline, "one Home at a time for a person");
}
