//! Talk: messages, email, calls and streams with one contact, over the command
//! set for people (`elastos:commands@0.1`). A first version, see
//! `docs/COMMAND_SET.md`.
//!
//! There is no microphone and no camera here. In a call the app sends a tone
//! and a small moving picture that it computes, and it says what it hears: the
//! pitch, how much came and how much was lost. So a person sees that the other
//! side's data really arrives.

mod media;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::rc::Rc;
use std::task::Poll;

wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/commands-0.1"],
    inline: "package example:talk;
        world app {
            include elastos:core/core@0.1.0;
            import elastos:ui/ui@0.2.0;
            import elastos:commands/messaging@0.1.0;
            import elastos:commands/email@0.1.0;
            import elastos:commands/voicecall@0.1.0;
            import elastos:commands/videocall@0.1.0;
            import elastos:commands/streaming@0.1.0;
            import elastos:commands/events@0.1.0;
            import elastos:commands/media@0.1.0;
        }",
    world: "example:talk/app",
    generate_all,
});

use elastos::commands::types::{CommandError, Event as News, Frame, Ring, Track};
use elastos::commands::{
    email, events as news, media as wire, messaging, streaming, videocall, voicecall,
};
use elastos::core::types::{BusError, Event};
use elastos::core::{capabilities, clock};
use elastos::ui::ui::{present, Block, Button, Choice, ChoiceState, Item, Selection, Span};
use media::{Hearing, Tone};

const PAGES: [&str; 3] = ["messages", "calls", "streams"];
/// The one stream that this app sends and receives.
const CHANNEL: &str = "counting";

type Job = Pin<Box<dyn Future<Output = ()>>>;

/// A call that rings or goes on.
struct Call {
    /// `voicecall` or `videocall`.
    service: &'static str,
    /// The right that every command about it is made with.
    right: String,
    session: String,
    person: String,
    rings_here: bool,
    live: bool,
    camera: bool,
    hears: Hearing,
}

/// A stream that comes in.
struct Watching {
    session: String,
    paused: bool,
    hears: Hearing,
}

#[derive(Default)]
struct State {
    page: usize,
    contact: Option<String>,
    /// What the person allowed: the name of the right, and its grant.
    grants: BTreeMap<String, String>,
    /// What waits in Inbox now. The person is not asked twice for the same.
    asking: BTreeSet<String>,
    /// The last things that happened.
    notes: VecDeque<String>,
    /// The email that can be answered: its ID and who wrote it.
    mail: Option<(String, String)>,
    call: Option<Call>,
    sends_stream: Option<String>,
    watching: Option<Watching>,
}

/// The app. Everything that waits is a job of its own, so an event is heard
/// while a message goes out and while a frame is on its way.
#[derive(Default)]
struct Talk {
    state: RefCell<State>,
    jobs: RefCell<Vec<Job>>,
    /// The screen no longer shows what is so.
    old_screen: Cell<bool>,
    /// Another job may have something to do.
    again: Cell<bool>,
    over: Cell<bool>,
    /// Why Home did not take the screen.
    failed: RefCell<Option<BusError>>,
}

/// Home's own words for each of the five errors.
fn why(error: CommandError) -> String {
    match error {
        CommandError::Unreachable(words)
        | CommandError::Busy(words)
        | CommandError::Rejected(words)
        | CommandError::NoCapability(words)
        | CommandError::CarrierOffline(words) => words,
    }
}

async fn sleep(ms: u64) {
    clock::sleep_until_ms(clock::now_ms() + ms).await;
}

/// A service in the words of a person.
fn called(service: &str) -> &'static str {
    match service {
        "messaging" => "messages",
        "email" => "email",
        "voicecall" => "calls",
        "videocall" => "video calls",
        _ => "streams",
    }
}

fn right(service: &str, whom: &str) -> String {
    format!("elastos://{service}:{whom}")
}

impl Talk {
    fn start(&self, job: impl Future<Output = ()> + 'static) {
        self.jobs.borrow_mut().push(Box::pin(job));
        self.again.set(true);
    }

    /// Changes what the app knows, and shows it soon.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        self.old_screen.set(true);
        self.again.set(true);
        change(&mut self.state.borrow_mut())
    }

    fn note(&self, words: impl Into<String>) {
        self.change(|state| {
            if state.notes.len() == 8 {
                state.notes.pop_back();
            }
            state.notes.push_front(words.into());
        });
    }

    /// Runs all jobs beside each other until the app is over.
    async fn run(&self) {
        let mut jobs: Vec<Job> = Vec::new();
        poll_fn(|context| loop {
            self.again.set(false);
            jobs.append(&mut self.jobs.borrow_mut());
            jobs.retain_mut(|job| job.as_mut().poll(context).is_pending());
            if self.over.get() {
                return Poll::Ready(());
            }
            if !self.again.get() {
                return Poll::Pending;
            }
        })
        .await
    }

    /// Shows the screen when it changed, a few times a second at most.
    async fn paint(self: Rc<Self>) {
        loop {
            poll_fn(|_| match self.old_screen.replace(false) {
                true => Poll::Ready(()),
                false => Poll::Pending,
            })
            .await;
            let screen = self.screen();
            if let Err(error) = present(screen).await {
                *self.failed.borrow_mut() = Some(error);
                return self.over.set(true);
            }
            sleep(300).await;
        }
    }

    /// The grant for this right. The person is asked once, in Inbox. The app
    /// listens for its events from then on.
    async fn allowed(self: &Rc<Self>, service: &'static str, whom: &str) -> Option<String> {
        let name = right(service, whom);
        if let Some(grant) = self.state.borrow().grants.get(&name) {
            return Some(grant.clone());
        }
        if !self.change(|state| state.asking.insert(name.clone())) {
            return None;
        }
        let what = called(service);
        self.note(format!("Inbox asks you about {what}."));
        let words = "Talk with a contact".to_string();
        let asked = capabilities::request(name.clone(), vec!["message".into()], words).await;
        self.change(|state| state.asking.remove(&name));
        let Ok(grant) = asked else {
            self.note(format!(
                "There was no yes for {what}. You can press it again."
            ));
            return None;
        };
        let new = self.change(|state| state.grants.insert(name.clone(), grant.id.clone()));
        if new.is_none() {
            self.start(self.clone().listen(service, name));
        }
        Some(grant.id)
    }

    /// Waits for what happens under one right, as long as the app has it.
    async fn listen(self: Rc<Self>, service: &'static str, name: String) {
        let mut finished = 0;
        loop {
            let grant = self.state.borrow().grants.get(&name).cloned();
            let Some(grant) = grant else {
                return;
            };
            match news::next(grant, finished).await {
                Ok(arrived) => {
                    finished = arrived.number;
                    self.happened(service, &name, arrived.event);
                }
                Err(error) => {
                    self.change(|state| state.grants.remove(&name));
                    let what = called(service);
                    self.note(format!("This app hears no more of {what}: {}", why(error)));
                    return;
                }
            }
        }
    }

    fn happened(self: &Rc<Self>, service: &'static str, name: &str, event: News) {
        match event {
            News::Ringing(ring) => self.rings(service, name, ring),
            News::Answered(session) => {
                self.note("They answered.");
                self.talk(&session);
            }
            News::Busy(session) => {
                self.call_over(&session, "They are in another call.");
            }
            News::NoAnswer(session) => {
                self.call_over(&session, "Nobody answered.");
            }
            News::Ended((session, error)) => {
                let words = match error {
                    None => "It has ended.".to_string(),
                    Some(CommandError::Rejected(_)) => "They turned it down.".to_string(),
                    Some(error) => format!("It has ended: {}.", why(error)),
                };
                if !self.call_over(&session, &words) {
                    self.note(format!("Stream: {words}"));
                }
            }
            News::Received(message) => {
                if let Some(subject) = &message.subject {
                    self.note(format!("Email \u{201c}{subject}\u{201d}: {}", message.body));
                    let mail = Some((message.id, message.sender));
                    self.change(|state| state.mail = mail);
                } else {
                    self.note(format!("They write: {}", message.body));
                }
            }
            News::Delivered(_) => self.note("It arrived at their Home."),
            News::Read(_) => self.note("Their app is finished with it."),
        }
    }

    // -- calls ----------------------------------------------------------------

    fn rings(&self, service: &'static str, name: &str, ring: Ring) {
        if !ring.incoming {
            return self.note("It rings at their Home.");
        }
        let kind = if service == "videocall" {
            "video call"
        } else {
            "call"
        };
        self.note(format!("A {kind} comes in."));
        self.change(|state| {
            state.page = 1;
            state.call = Some(Call {
                service,
                right: name.to_string(),
                session: ring.session,
                person: ring.person,
                rings_here: true,
                live: false,
                camera: service == "videocall",
                hears: Hearing::default(),
            });
        });
    }

    async fn dial(self: Rc<Self>, service: &'static str) {
        let Some(person) = self.state.borrow().contact.clone() else {
            return;
        };
        let Some(grant) = self.allowed(service, &person).await else {
            return;
        };
        let camera = service == "videocall";
        let dialed = match camera {
            true => videocall::dial(grant, person.clone(), true, true).await,
            false => voicecall::dial(grant, person.clone()).await,
        };
        match dialed {
            Ok(session) => self.change(|state| {
                state.call = Some(Call {
                    service,
                    right: right(service, &person),
                    session,
                    person,
                    rings_here: false,
                    live: false,
                    camera,
                    hears: Hearing::default(),
                });
            }),
            Err(error) => self.note(format!("No call: {}", why(error))),
        }
    }

    /// The call that is there now, for a command about it: its service, its
    /// grant and its session.
    fn line(&self) -> Option<(&'static str, String, String)> {
        let state = self.state.borrow();
        let call = state.call.as_ref()?;
        let grant = state.grants.get(&call.right)?;
        Some((call.service, grant.clone(), call.session.clone()))
    }

    async fn answer(self: Rc<Self>) {
        let Some((service, grant, session)) = self.line() else {
            return;
        };
        let taken = match service {
            "videocall" => videocall::answer(grant, session.clone(), true, true).await,
            _ => voicecall::answer(grant, session.clone()).await,
        };
        match taken {
            Ok(()) => self.talk(&session),
            Err(error) => {
                self.call_over(&session, &why(error));
            }
        }
    }

    async fn hang_up(self: Rc<Self>) {
        let Some((service, grant, session)) = self.line() else {
            return;
        };
        let ended = match service {
            "videocall" => videocall::hangup(grant, session.clone()).await,
            _ => voicecall::hangup(grant, session.clone()).await,
        };
        let words = ended.map_or_else(why, |()| "You hung up.".into());
        self.call_over(&session, &words);
    }

    /// Both sides are there: sound and picture go out and come in.
    fn talk(self: &Rc<Self>, session: &str) {
        let camera = self.change(|state| {
            let call = state.call.as_mut().filter(|call| call.session == session)?;
            (call.live, call.rings_here) = (true, false);
            Some(call.camera)
        });
        let Some(camera) = camera else {
            return;
        };
        // Each side has a tone of its own, so nobody hears themselves.
        let tone = if self.dialed() { 440 } else { 660 };
        self.start(self.clone().speak(session.to_string(), tone));
        self.start(self.clone().hear(session.to_string()));
        if camera {
            self.start(self.clone().film(session.to_string()));
        }
    }

    fn dialed(&self) -> bool {
        let state = self.state.borrow();
        let call = state.call.as_ref();
        call.is_some_and(|call| !call.right.ends_with(":self"))
    }

    /// The grant, while this session still goes on.
    fn goes_on(&self, session: &str) -> Option<String> {
        let (_, grant, now) = self.line()?;
        (now == session).then_some(grant)
    }

    async fn speak(self: Rc<Self>, session: String, tone: u32) {
        let mut tone = Tone::new(tone);
        let mut position = 0;
        while let Some(grant) = self.goes_on(&session) {
            let bytes = tone.next_20_ms();
            let frame = Frame {
                track: Track::Voice,
                position,
                bytes,
            };
            if wire::send(grant, session.clone(), frame).await.is_err() {
                return;
            }
            position += 1;
            sleep(20).await;
        }
    }

    async fn film(self: Rc<Self>, session: String) {
        let mut position = 0;
        while let Some(grant) = self.goes_on(&session) {
            let frame = Frame {
                track: Track::Picture,
                position,
                bytes: media::picture(position),
            };
            if wire::send(grant, session.clone(), frame).await.is_err() {
                return;
            }
            position += 1;
            sleep(200).await;
        }
    }

    async fn hear(self: Rc<Self>, session: String) {
        while let Some(grant) = self.goes_on(&session) {
            let Ok(frame) = wire::next(grant, session.clone()).await else {
                return;
            };
            let mut state = self.state.borrow_mut();
            let call = state.call.as_mut().filter(|call| call.session == session);
            // The app's own screen follows now and then, not with each piece.
            let shows = call.is_some_and(|call| hear(&mut call.hears, frame));
            drop(state);
            if shows {
                self.change(|_| ());
            }
        }
    }

    async fn share_screen(self: Rc<Self>) {
        let Some((_, grant, session)) = self.line() else {
            return;
        };
        if let Err(error) = videocall::share_screen(grant.clone(), session.clone()).await {
            return self.note(format!("No screen: {}", why(error)));
        }
        let frame = Frame {
            track: Track::Screen,
            position: 0,
            bytes: "The plan for tomorrow".into(),
        };
        match wire::send(grant, session, frame).await {
            Ok(()) => self.note("They see your screen."),
            Err(error) => self.note(format!("No screen: {}", why(error))),
        }
    }

    /// Whether this was the call.
    fn call_over(&self, session: &str, words: &str) -> bool {
        let over = self.change(|state| {
            let call = state.call.take_if(|call| call.session == session)?;
            Some(match call.live {
                true => format!("{words} You heard {}", call.hears.in_words()),
                false => words.to_string(),
            })
        });
        let was_the_call = over.is_some();
        if let Some(words) = over {
            self.note(words);
        }
        was_the_call
    }

    // -- messages -------------------------------------------------------------

    async fn write(self: Rc<Self>, body: String) {
        let Some(person) = self.state.borrow().contact.clone() else {
            return;
        };
        let Some(grant) = self.allowed("messaging", &person).await else {
            return;
        };
        let sent = messaging::send(grant, person, body.clone(), Vec::new()).await;
        self.sent(&body, sent);
    }

    async fn write_email(self: Rc<Self>, text: String) {
        let Some(person) = self.state.borrow().contact.clone() else {
            return;
        };
        let Some(grant) = self.allowed("email", &person).await else {
            return;
        };
        let (subject, body) = text.split_once(':').unwrap_or(("A word", &text));
        let (subject, body) = (subject.trim().to_string(), body.trim().to_string());
        let sent = email::send(grant, person, subject.clone(), body, Vec::new()).await;
        self.sent(&subject, sent);
    }

    async fn answer_email(self: Rc<Self>, body: String) {
        let Some((id, sender)) = self.state.borrow().mail.clone() else {
            return;
        };
        let Some(grant) = self.allowed("email", &sender).await else {
            return;
        };
        let sent = email::reply(grant, id, body.clone()).await;
        self.sent(&body, sent);
    }

    fn sent(&self, what: &str, sent: Result<String, CommandError>) {
        self.note(match sent {
            Ok(_) => format!("On its way: {what}"),
            Err(error) => format!("Not sent: {}", why(error)),
        });
    }

    // -- streams --------------------------------------------------------------

    async fn publish(self: Rc<Self>) {
        let Some(grant) = self.allowed("streaming", "self").await else {
            return;
        };
        let started = streaming::publish(grant.clone(), CHANNEL.into()).await;
        let session = match started {
            Ok(session) => session,
            Err(error) => return self.note(format!("No stream: {}", why(error))),
        };
        self.change(|state| state.sends_stream = Some(session.clone()));
        self.note("Your contacts can receive your stream.");
        let mut position = 0;
        while self.state.borrow().sends_stream.as_ref() == Some(&session) {
            position += 1;
            let frame = Frame {
                track: Track::Data,
                position,
                bytes: format!("number {position}").into(),
            };
            if wire::send(grant.clone(), session.clone(), frame)
                .await
                .is_err()
            {
                self.change(|state| state.sends_stream = None);
                return self.note("Your stream has ended.");
            }
            sleep(200).await;
        }
    }

    async fn stop_stream(self: Rc<Self>) {
        let Some(session) = self.change(|state| state.sends_stream.take()) else {
            return;
        };
        let Some(grant) = self.allowed("streaming", "self").await else {
            return;
        };
        let stopped = streaming::stop(grant, session).await;
        self.note(stopped.map_or_else(why, |()| "You stopped your stream.".into()));
    }

    async fn watch(self: Rc<Self>) {
        let Some(person) = self.state.borrow().contact.clone() else {
            return;
        };
        let Some(grant) = self.allowed("streaming", &person).await else {
            return;
        };
        let subscribed = streaming::subscribe(grant.clone(), person, CHANNEL.into()).await;
        let session = match subscribed {
            Ok(session) => session,
            Err(error) => return self.note(format!("No stream: {}", why(error))),
        };
        self.change(|state| {
            state.watching = Some(Watching {
                session: session.clone(),
                paused: false,
                hears: Hearing::default(),
            });
        });
        while let Ok(frame) = wire::next(grant.clone(), session.clone()).await {
            let goes_on = self.change(|state| {
                let watching = state.watching.as_mut();
                let watching = watching.filter(|it| it.session == session)?;
                hear(&mut watching.hears, frame);
                Some(())
            });
            if goes_on.is_none() {
                return;
            }
        }
        self.change(|state| state.watching.take_if(|it| it.session == session));
    }

    /// `pause`, `seek` and `stop` for the stream that comes in.
    async fn steer(self: Rc<Self>, how: &'static str) {
        let held = {
            let state = self.state.borrow();
            let watching = state.watching.as_ref();
            let person = state.contact.clone().unwrap_or_default();
            let grant = state.grants.get(&right("streaming", &person));
            watching.zip(grant).map(|(watching, grant)| {
                let last = watching.hears.position;
                (grant.clone(), watching.session.clone(), last)
            })
        };
        let Some((grant, session, last)) = held else {
            return;
        };
        let done = match how {
            "pause" => streaming::pause(grant, session.clone()).await,
            "go-on" => streaming::seek(grant, session.clone(), last + 1).await,
            "back" => streaming::seek(grant, session.clone(), 1).await,
            _ => streaming::stop(grant, session.clone()).await,
        };
        if let Err(error) = done {
            return self.note(why(error));
        }
        self.change(|state| {
            if how == "stop" {
                state.watching.take_if(|it| it.session == session);
            } else if let Some(watching) = &mut state.watching {
                watching.paused = how == "pause";
                if how == "back" {
                    watching.hears = Hearing::default();
                }
            }
        });
    }

    // -- the person -----------------------------------------------------------

    fn input(self: &Rc<Self>, event: Event) {
        let me = self.clone();
        match event {
            Event::Pressed(action) => match action.as_str() {
                "reach" => self.start(async move {
                    for service in ["messaging", "email", "voicecall", "videocall"] {
                        me.allowed(service, "self").await;
                    }
                }),
                "call" => self.start(me.dial("voicecall")),
                "video" => self.start(me.dial("videocall")),
                "answer" => self.start(me.answer()),
                "hang-up" => self.start(me.hang_up()),
                "screen" => self.start(me.share_screen()),
                "publish" => self.start(me.publish()),
                "stop-mine" => self.start(me.stop_stream()),
                "watch" => self.start(me.watch()),
                "pause" => self.start(me.steer("pause")),
                "go-on" => self.start(me.steer("go-on")),
                "back" => self.start(me.steer("back")),
                "stop" => self.start(me.steer("stop")),
                _ => {}
            },
            Event::TextSubmitted((action, text)) => {
                let text = text.trim().to_string();
                match action.as_str() {
                    "contact" => {
                        let contact = (!text.is_empty()).then_some(text);
                        self.change(|state| state.contact = contact);
                    }
                    _ if text.is_empty() => {}
                    "write" => self.start(me.write(text)),
                    "email" => self.start(me.write_email(text)),
                    "reply" => self.start(me.answer_email(text)),
                    _ => {}
                }
            }
            Event::SelectChanged((_, page)) => {
                let page = PAGES.iter().position(|name| *name == page);
                self.change(|state| state.page = page.unwrap_or_default());
            }
            Event::GrantRevoked(grant) => {
                self.change(|state| state.grants.retain(|_, held| *held != grant));
            }
            // Nothing changed. A new screen would only take away the one that
            // the person is typing into.
            _ => return,
        }
        // Pressed buttons work again with the next screen.
        self.change(|_| ());
    }

    fn screen(&self) -> Vec<Block> {
        let state = self.state.borrow();
        let mut screen = vec![heading(1, "Talk")];
        let Some(contact) = &state.contact else {
            screen.push(words(
                "Type the ID or the Elastos Number of one of your contacts. They find it in People, as \u{201c}Your ID\u{201d}.",
            ));
            screen.push(field("contact", "Contact"));
            return screen;
        };
        screen.push(words(format!("With {contact}")));
        let page = Selection {
            options: PAGES.map(String::from).to_vec(),
            selected: PAGES[state.page].into(),
        };
        screen.push(Block::Choice(Choice {
            control: button("page", "Page"),
            state: ChoiceState::Select(page),
        }));
        match state.page {
            0 => {
                screen.push(field("write", "Send a message"));
                screen.push(field("email", "Send an email (subject: text)"));
                if state.mail.is_some() {
                    screen.push(field("reply", "Answer the last email"));
                }
            }
            1 => calls(&state, &mut screen),
            _ => streams(&state, &mut screen),
        }
        let reachable = state.grants.keys().filter(|name| name.ends_with(":self"));
        if reachable.count() < 4 {
            screen.push(Block::Button(button("reach", "Let my contacts reach me")));
        }
        if !state.notes.is_empty() {
            let item = |note: &String| Item::Spans(vec![Span::Plain(short(note))]);
            screen.push(Block::List((false, state.notes.iter().map(item).collect())));
        }
        screen
    }
}

/// Whether the screen should follow now.
fn hear(hears: &mut Hearing, frame: Frame) -> bool {
    match frame.track {
        Track::Voice => hears.sound(frame.position, &frame.bytes),
        Track::Picture => {
            hears.picture = media::in_letters(&frame.bytes);
            false
        }
        Track::Screen => {
            hears.screen = media::text(&frame.bytes);
            true
        }
        Track::Data => {
            hears.piece(frame.position, &frame.bytes);
            true
        }
    }
}

fn calls(state: &State, screen: &mut Vec<Block>) {
    let Some(call) = &state.call else {
        screen.push(Block::Button(button("call", "Call")));
        screen.push(Block::Button(button("video", "Video call")));
        return;
    };
    if call.rings_here {
        screen.push(words(format!("{} calls you.", call.person)));
        screen.push(Block::Button(button("answer", "Answer")));
        screen.push(Block::Button(button("hang-up", "Turn down")));
        return;
    }
    match call.live {
        true => screen.push(words(format!(
            "In a call. You hear {}",
            call.hears.in_words()
        ))),
        false => screen.push(words("You call them.")),
    }
    if !call.hears.picture.is_empty() {
        screen.push(Block::CodeBlock(call.hears.picture.clone()));
    }
    if !call.hears.screen.is_empty() {
        screen.push(words(format!("Their screen: {}", call.hears.screen)));
    }
    if call.live && call.camera {
        screen.push(Block::Button(button("screen", "Share my screen")));
    }
    screen.push(Block::Button(button("hang-up", "Hang up")));
}

fn streams(state: &State, screen: &mut Vec<Block>) {
    screen.push(match state.sends_stream {
        None => Block::Button(button("publish", "Start my stream")),
        Some(_) => Block::Button(button("stop-mine", "Stop my stream")),
    });
    let Some(watching) = &state.watching else {
        screen.push(Block::Button(button("watch", "Receive their stream")));
        return;
    };
    screen.push(words(format!("Their stream says: {}", watching.hears.text)));
    screen.push(Block::Button(match watching.paused {
        true => button("go-on", "Go on"),
        false => button("pause", "Pause"),
    }));
    screen.push(Block::Button(button("back", "Back to the start")));
    screen.push(Block::Button(button("stop", "Stop receiving")));
}

/// A text on the screen has a limit, and a message can be longer.
fn short(text: &str) -> String {
    let mut short: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
    if text.chars().count() > 200 {
        short.push('\u{2026}');
    }
    short
}

fn heading(level: u8, text: &str) -> Block {
    Block::Heading((level, vec![Span::Plain(text.into())]))
}

fn words(text: impl Into<String>) -> Block {
    Block::Paragraph(vec![Span::Plain(short(&text.into()))])
}

fn button(action: &str, label: &str) -> Button {
    Button {
        action: action.into(),
        label: vec![Span::Plain(label.into())],
        grant: None,
    }
}

fn field(action: &str, label: &str) -> Block {
    Block::Composer(button(action, label))
}

struct App;

impl exports::elastos::core::lifecycle::Guest for App {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let talk = Rc::new(Talk::default());
        talk.change(|_| ());
        talk.start(talk.clone().paint());
        let person = talk.clone();
        talk.start(async move {
            while let Some(event) = events.next().await {
                if matches!(event, Event::StopRequested) {
                    break;
                }
                person.input(event);
            }
            person.over.set(true);
        });
        talk.run().await;
        let failed = talk.failed.take();
        failed.map_or(Ok(()), Err)
    }
}

export!(App);
