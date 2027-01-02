//! Home's dispatch: who may do what, which module does it, and what the apps
//! of a person hear of it. All of it is in memory. A restart of Home ends every
//! call and forgets the messages that no app has taken.

mod incoming;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use elastos_common::command_set::{
    Command, CommandError, Event, Frame, MediaCall, Message, Outcome, Reach, Refusal, Ring,
    Service, Track, Whom, MAX_FRAME_BYTES,
};
use elastos_common::localhost::is_webspace_object;
use tokio::sync::watch;

use crate::{Carried, Module, People, Receiver, Signal};

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_SUBJECT_BYTES: usize = 512;
const MAX_ATTACHMENTS: usize = 16;
const MAX_ATTACHMENT_BYTES: usize = 512;
const MAX_CHANNEL_BYTES: usize = 64;
/// Messages that wait for a person's apps, for each service.
const MAX_MESSAGES: usize = 64;
/// All events that wait, and the messages whose `read` or answer is still open.
/// The oldest gives way. A message in the queue never does.
const MAX_NOTES: usize = 256;
/// Streams that a person sends, and streams that they receive.
const MAX_STREAMS: usize = 4;
const MAX_LISTENERS: usize = 32;
/// What `seek` can go back to.
const WINDOW: usize = 128;
/// Frames that wait for one app. Then the oldest is lost.
const MAX_FRAMES: usize = 256;
/// How long a Home that stops waits until the others heard it.
const LAST_WORDS: Duration = Duration::from_secs(2);

const NOT_ALLOWED: &str = "the person did not allow this app that";
const NO_CONTACT: &str = "this person is not one of your verified contacts";
const NOT_SENT: &str = "a message has at most 32 KiB, 16 attachments and a short subject";
const BAD_ATTACHMENT: &str = "an attachment is not a WebSpace reference";
const NO_VERB: &str = "this service has no such command";
const OVER: &str = "this session is over";
const TOO_MANY: &str = "too many commands in one minute";

type Answer = Result<Outcome, Refusal>;
/// A signal that is on its way to another Home.
type Told = tokio::task::JoinHandle<()>;

fn no(error: CommandError, words: &str) -> Refusal {
    Refusal::new(error, words)
}

/// Which app asks, in which launch of it, and for whom.
#[derive(Clone, Debug)]
pub struct Caller {
    pub person: String,
    /// Stays the same when the app is opened again.
    pub app: String,
    pub launch: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long a call rings.
    pub ring: Duration,
    /// How long one wait for an event or a frame is kept open.
    pub wait: Duration,
    /// Messages, calls and streams that a person's apps may start.
    pub per_minute: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ring: Duration::from_secs(30),
            wait: Duration::from_secs(25),
            per_minute: 120,
        }
    }
}

/// Who hears an event.
enum Owner {
    /// The first app of the person that may be reached and asks.
    Anyone,
    App(String),
    Launch(String),
}

struct Waiting {
    number: u64,
    /// The other person.
    about: String,
    owner: Owner,
    /// The launch that has it, and the right it asked with.
    lent: Option<(String, Whom)>,
    event: Event,
}

impl Waiting {
    fn is_for(&self, who: &Caller, whom: &Whom) -> bool {
        let own = match &self.owner {
            Owner::Anyone => return *whom == Whom::Me,
            Owner::App(app) => *app == who.app,
            Owner::Launch(launch) => *launch == who.launch,
        };
        own && match whom {
            Whom::Me => true,
            Whom::Person(person) => *person == self.about,
        }
    }

    fn rings(&self, session: &str) -> bool {
        matches!(&self.event, Event::Ringing(ring) if ring.session == session)
    }
}

/// What one service has for the apps of one person.
#[derive(Default)]
struct Mailbox {
    last: u64,
    events: VecDeque<Waiting>,
}

impl Mailbox {
    fn add(&mut self, about: &str, owner: Owner, event: Event) {
        if self.events.len() >= MAX_NOTES {
            let gives_way = |it: &Waiting| !matches!(it.event, Event::Received(_));
            if let Some(oldest) = self.events.iter().position(gives_way) {
                self.events.remove(oldest);
            }
        }
        self.last += 1;
        self.events.push_back(Waiting {
            number: self.last,
            about: about.to_string(),
            owner,
            lent: None,
            event,
        });
    }

    fn messages(&self) -> usize {
        let is_message = |it: &&Waiting| matches!(it.event, Event::Received(_));
        self.events.iter().filter(is_message).count()
    }

    /// The app is done with what it got under this right up to `finished`.
    fn finish(&mut self, who: &Caller, whom: &Whom, finished: u64) -> Vec<Waiting> {
        let done = |it: &Waiting| {
            let held = |(launch, right): &(String, Whom)| *launch == who.launch && right == whom;
            it.number <= finished && it.lent.as_ref().is_some_and(held)
        };
        let (done, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.events).into_iter().partition(done);
        self.events = kept.into();
        done
    }

    /// The event this launch holds under this right, or else the next one.
    fn lend(&mut self, who: &Caller, whom: &Whom) -> Option<(u64, Event)> {
        let loan = (who.launch.clone(), whom.clone());
        let held = |it: &Waiting| it.lent.as_ref() == Some(&loan);
        let next = |it: &Waiting| it.lent.is_none() && it.is_for(who, whom);
        let events = &mut self.events;
        let at = events
            .iter()
            .position(held)
            .or_else(|| events.iter().position(next))?;
        let event = &mut events[at];
        event.lent = Some(loan);
        Some((event.number, event.event.clone()))
    }

    /// Nobody needs to ring for this call any more.
    fn withdraw_ring(&mut self, session: &str) {
        self.events.retain(|it| !it.rings(session));
    }
}

/// A call, or a stream that somebody receives.
struct Session {
    service: Service,
    peer: String,
    incoming: bool,
    /// The launch that dialed, answered or subscribed.
    launch: Option<String>,
    /// The launch that was told of an incoming call.
    rings_in: Option<String>,
    live: bool,
    /// The app was told that it rings at the other side.
    rung: bool,
    /// A stream that ended with frames which its app has not taken.
    over: bool,
    sends: BTreeSet<Track>,
    hears: BTreeSet<Track>,
    frames: VecDeque<Frame>,
}

impl Session {
    /// The right that every command about this session is made with.
    fn right(&self) -> Reach {
        let whom = match self.incoming {
            true => Whom::Me,
            false => Whom::Person(self.peer.clone()),
        };
        let service = self.service;
        Reach { service, whom }
    }
}

struct Listener {
    person: String,
    paused: bool,
}

/// A stream that a person of this Home sends.
struct Stream {
    channel: String,
    launch: String,
    window: VecDeque<Frame>,
    listeners: BTreeMap<String, Listener>,
}

/// A message that an app sent.
struct Sent {
    id: String,
    me: String,
    to: String,
    app: String,
    service: Service,
    delivered: bool,
}

/// An email that can be answered.
struct Mail {
    id: String,
    me: String,
    from: String,
    subject: String,
}

/// A person of this Home, and the name of a session.
type Place = (String, String);

#[derive(Default)]
struct State {
    /// The people of this Home who can be reached.
    here: BTreeSet<String>,
    mailboxes: BTreeMap<(String, Service), Mailbox>,
    sessions: BTreeMap<Place, Session>,
    streams: BTreeMap<Place, Stream>,
    sent: VecDeque<Sent>,
    mails: VecDeque<Mail>,
    /// The newest wait of a launch, for each thing it can wait for.
    waits: BTreeMap<Place, u64>,
    tickets: u64,
    commands: BTreeMap<String, VecDeque<Instant>>,
}

impl State {
    fn mailbox(&mut self, me: &str, service: Service) -> &mut Mailbox {
        self.mailboxes.entry((me.to_string(), service)).or_default()
    }

    fn in_a_call(&self, me: &str) -> bool {
        let mut sessions = self.sessions.iter();
        sessions.any(|((person, _), session)| person == me && session.service.is_call())
    }

    /// A new wait. An older one for the same thing ends.
    fn wait(&mut self, launch: &str, what: String) -> (Place, u64) {
        self.tickets += 1;
        let place = (launch.to_string(), what);
        self.waits.insert(place.clone(), self.tickets);
        (place, self.tickets)
    }

    fn still_waits(&self, (place, ticket): &(Place, u64)) -> Result<(), Refusal> {
        match self.waits.get(place) == Some(ticket) {
            true => Ok(()),
            false => Err(no(CommandError::Busy, "this app asked for the same again")),
        }
    }

    fn within_limit(&mut self, person: &str, most: usize) -> Result<(), Refusal> {
        let started = self.commands.entry(person.to_string()).or_default();
        while started
            .front()
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(60))
        {
            started.pop_front();
        }
        if started.len() >= most {
            return Err(no(CommandError::Busy, TOO_MANY));
        }
        started.push_back(Instant::now());
        Ok(())
    }

    /// The app hears once that its message arrived.
    fn delivered(&mut self, id: &str) {
        let Some(sent) = self.sent.iter_mut().find(|sent| sent.id == id) else {
            return;
        };
        if !std::mem::replace(&mut sent.delivered, true) {
            let (me, to, service) = (sent.me.clone(), sent.to.clone(), sent.service);
            let owner = Owner::App(sent.app.clone());
            self.mailbox(&me, service)
                .add(&to, owner, Event::Delivered(id.to_string()));
        }
    }

    /// The app that dialed hears once that it rings.
    fn rung(&mut self, place: &Place) {
        let Some(session) = self.sessions.get_mut(place) else {
            return;
        };
        if std::mem::replace(&mut session.rung, true) || session.incoming {
            return;
        }
        let ring = Ring {
            session: place.1.clone(),
            person: session.peer.clone(),
            incoming: false,
            camera: session.sends.contains(&Track::Picture),
            microphone: session.sends.contains(&Track::Voice),
        };
        let (peer, service) = (session.peer.clone(), session.service);
        let owner = Owner::Launch(session.launch.clone().unwrap_or_default());
        self.mailbox(&place.0, service)
            .add(&peer, owner, Event::Ringing(ring));
    }

    /// A call that this launch rang for, and no longer does, rings in the next
    /// app that asks.
    fn ring_elsewhere(&mut self, launch: &str, ends: impl Fn(&Reach) -> bool) {
        let mut rings = Vec::new();
        for ((me, id), session) in &mut self.sessions {
            let right = session.right();
            let rang = session.rings_in.take_if(|it| it == launch && ends(&right));
            if rang.is_none() || session.live {
                continue;
            }
            let ring = Ring {
                session: id.clone(),
                person: session.peer.clone(),
                incoming: true,
                camera: session.hears.contains(&Track::Picture),
                microphone: session.hears.contains(&Track::Voice),
            };
            rings.push((me.clone(), session.service, ring));
        }
        for (me, service, ring) in rings {
            let mailbox = self.mailbox(&me, service);
            if !mailbox.events.iter().any(|it| it.rings(&ring.session)) {
                let from = ring.person.clone();
                mailbox.add(&from, Owner::Anyone, Event::Ringing(ring));
            }
        }
    }

    /// Takes the session away and tells its app what happened. A call that no
    /// app had seen ring leaves nothing behind.
    fn end(&mut self, place: &Place, event: Event) -> Option<Session> {
        let session = self.sessions.remove(place)?;
        let mailbox = self.mailbox(&place.0, session.service);
        // Who called hears everything in turn, `ringing` too.
        if session.incoming {
            mailbox.withdraw_ring(&place.1);
        }
        let hears = session.launch.as_ref().or(session.rings_in.as_ref());
        if let Some(launch) = hears.cloned() {
            mailbox.add(&session.peer, Owner::Launch(launch), event);
        }
        Some(session)
    }
}

fn tracks(service: Service, camera: bool, microphone: bool) -> Result<BTreeSet<Track>, Refusal> {
    if service == Service::Voicecall && (camera || !microphone) {
        return Err(no(CommandError::Rejected, "a voice call has voice only"));
    }
    let picture = camera.then_some(Track::Picture);
    let voice = microphone.then_some(Track::Voice);
    Ok(picture.into_iter().chain(voice).collect())
}

/// A name that another Home chose.
fn is_plain_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn check_channel(channel: &str) -> Result<(), Refusal> {
    let fits = (1..=MAX_CHANNEL_BYTES).contains(&channel.len());
    match fits && !channel.chars().any(char::is_control) {
        true => Ok(()),
        false => Err(no(
            CommandError::Rejected,
            "a stream needs a name of 1 to 64 bytes",
        )),
    }
}

fn check_message(
    service: Service,
    subject: Option<&str>,
    body: &str,
    attachments: &[String],
) -> Result<(), Refusal> {
    if subject.is_some() != (service == Service::Email) {
        return Err(no(
            CommandError::Rejected,
            "an email has a subject, a message has none",
        ));
    }
    let fits = body.len() <= MAX_BODY_BYTES
        && subject
            .is_none_or(|it| it.len() <= MAX_SUBJECT_BYTES && !it.chars().any(char::is_control))
        && attachments.len() <= MAX_ATTACHMENTS
        && attachments
            .iter()
            .all(|it| it.len() <= MAX_ATTACHMENT_BYTES);
    if !fits {
        return Err(no(CommandError::Rejected, NOT_SENT));
    }
    match attachments.iter().all(|uri| is_webspace_object(uri)) {
        true => Ok(()),
        false => Err(no(CommandError::Rejected, BAD_ATTACHMENT)),
    }
}

/// A command about one person needs the right to that person, any other the
/// right to be reached.
fn allowed(reach: &Reach, whom: Whom) -> Result<(), Refusal> {
    match reach.whom == whom {
        true => Ok(()),
        false => Err(no(CommandError::NoCapability, NOT_ALLOWED)),
    }
}

fn to_person(reach: &Reach, person: &str) -> Result<(), Refusal> {
    allowed(reach, Whom::Person(person.to_string()))
}

fn push<T>(queue: &mut VecDeque<T>, item: T, most: usize) {
    if queue.len() >= most {
        queue.pop_front();
    }
    queue.push_back(item);
}

struct Inner {
    people: Arc<dyn People>,
    /// The module that the owner chose for each service.
    modules: BTreeMap<Service, Arc<dyn Module>>,
    limits: Limits,
    state: Mutex<State>,
    news: watch::Sender<()>,
    /// Apart from `news`, so media wakes nobody who waits for an event.
    frames: watch::Sender<()>,
    runtime: tokio::runtime::Handle,
    myself: Weak<Inner>,
}

/// See the crate's own page. A clone is the same switchboard.
#[derive(Clone)]
pub struct Switchboard(Arc<Inner>);

impl Switchboard {
    /// Needs a running tokio runtime, and stays in it. A service without a
    /// module is `carrier-offline`.
    pub fn new(
        people: Arc<dyn People>,
        modules: BTreeMap<Service, Arc<dyn Module>>,
        limits: Limits,
    ) -> Self {
        Self(Arc::new_cyclic(|myself| Inner {
            people,
            modules,
            limits,
            state: Mutex::default(),
            news: watch::Sender::new(()),
            frames: watch::Sender::new(()),
            runtime: tokio::runtime::Handle::current(),
            myself: myself.clone(),
        }))
    }

    /// This person of this Home can be reached from now on.
    pub fn person_here(&self, person: &str) {
        self.0.locked().here.insert(person.to_string());
        for module in self.0.each_module() {
            let home: Weak<Inner> = Arc::downgrade(&self.0);
            if let Err(error) = module.here(person, home) {
                tracing::warn!(
                    error = error.code(),
                    "a person cannot be reached by commands"
                );
            }
        }
    }

    pub fn person_away(&self, person: &str) {
        self.0.locked().here.remove(person);
        for module in self.0.each_module() {
            module.away(person);
        }
    }

    /// One command of an app. `reach` is the right it came with, and the
    /// caller has checked that the app has it now.
    pub async fn command(&self, who: &Caller, reach: &Reach, command: Command) -> Answer {
        let (home, service) = (&self.0, reach.service);
        match (service, command) {
            (_, Command::NextEvent { finished }) => home.next_event(who, reach, finished).await,
            (
                Service::Messaging | Service::Email,
                Command::Send {
                    to,
                    subject,
                    body,
                    attachments,
                },
            ) => {
                to_person(reach, &to)?;
                let message = Outgoing {
                    to,
                    subject,
                    body,
                    attachments,
                    answers: None,
                };
                home.send(who, service, message).await
            }
            (Service::Email, Command::Reply { message, body }) => {
                home.reply(who, reach, message, body).await
            }
            (
                Service::Voicecall | Service::Videocall,
                Command::Dial {
                    to,
                    camera,
                    microphone,
                },
            ) => {
                to_person(reach, &to)?;
                let sends = tracks(service, camera, microphone)?;
                home.dial(who, service, to, sends).await
            }
            (
                Service::Voicecall | Service::Videocall,
                Command::Answer {
                    session,
                    camera,
                    microphone,
                },
            ) => {
                let sends = tracks(service, camera, microphone)?;
                home.answer(who, reach, session, sends).await
            }
            (Service::Voicecall | Service::Videocall, Command::Hangup { session })
            | (Service::Streaming, Command::Stop { session }) => {
                home.hang_up(who, reach, session).await
            }
            (Service::Videocall, Command::ShareScreen { session }) => {
                home.share_screen(who, reach, session).await
            }
            (Service::Streaming, Command::Publish { channel }) => {
                allowed(reach, Whom::Me)?;
                home.publish(who, channel)
            }
            (Service::Streaming, Command::Subscribe { publisher, channel }) => {
                to_person(reach, &publisher)?;
                home.subscribe(who, publisher, channel).await
            }
            (Service::Streaming, Command::Pause { session }) => {
                let signal = Signal::Pause {
                    session: session.clone(),
                };
                home.steer(who, reach, session, signal).await
            }
            (Service::Streaming, Command::Seek { session, position }) => {
                let signal = Signal::Seek {
                    session: session.clone(),
                    position,
                };
                home.steer(who, reach, session, signal).await
            }
            _ => Err(no(CommandError::Rejected, NO_VERB)),
        }
    }

    /// One frame of an app, or its wait for one. Commands and events do not
    /// stand in the same queue.
    pub async fn media(&self, who: &Caller, reach: &Reach, call: MediaCall) -> Answer {
        match call {
            MediaCall::Send { session, frame } => self.0.send_frame(who, reach, session, frame),
            MediaCall::Next { session } => self.0.next_frame(who, reach, session).await,
        }
    }

    /// The app was closed, signed out or locked away. Its calls and streams
    /// end, and what it had not finished is the next event again.
    pub fn launch_ended(&self, launch: &str) {
        self.0.let_go(launch, None);
    }

    /// This launch may no longer do what `right` allowed. Its calls and streams
    /// under that right end, and the rest of the launch goes on.
    pub fn right_ended(&self, launch: &str, right: &Reach) {
        self.0.let_go(launch, Some(right));
    }

    /// `me` and `other` are contacts no longer. Every call and stream between
    /// them ends here and now. Home calls this once the removal is recorded,
    /// so a new one finds no contact.
    pub fn parted(&self, me: &str, other: &str) {
        self.0.parted(me, other);
    }

    /// Ends everything and tells the other side. Nobody of this Home can be
    /// reached after it.
    pub async fn stop(&self) {
        let (launches, here): (BTreeSet<String>, _) = {
            let state = self.0.locked();
            let sessions = state.sessions.values().filter_map(|it| it.launch.clone());
            let streams = state.streams.values().map(|it| it.launch.clone());
            (sessions.chain(streams).collect(), state.here.clone())
        };
        let told: Vec<_> = launches
            .iter()
            .flat_map(|launch| self.0.let_go(launch, None))
            .collect();
        let all = async {
            for one in told {
                let _ = one.await;
            }
        };
        let _ = tokio::time::timeout(LAST_WORDS, all).await;
        for person in here {
            self.person_away(&person);
        }
    }
}

struct Outgoing {
    to: String,
    subject: Option<String>,
    body: String,
    attachments: Vec<String>,
    answers: Option<String>,
}

impl Inner {
    fn locked(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn told(&self) {
        self.news.send_modify(|()| ());
    }

    /// Every module once.
    fn each_module(&self) -> Vec<Arc<dyn Module>> {
        let mut found: Vec<Arc<dyn Module>> = Vec::new();
        for module in self.modules.values() {
            if !found.iter().any(|other| Arc::ptr_eq(other, module)) {
                found.push(module.clone());
            }
        }
        found
    }

    fn module(&self, service: Service, me: &str) -> Result<&Arc<dyn Module>, Refusal> {
        let chosen = self.modules.get(&service);
        chosen
            .filter(|module| module.online(me))
            .ok_or_else(|| CommandError::CarrierOffline.into())
    }

    /// The module for a command to `to`, when the two are contacts.
    fn way_to(&self, service: Service, me: &str, to: &str) -> Result<&Arc<dyn Module>, Refusal> {
        let module = self.module(service, me)?;
        match me != to && self.people.know_each_other(me, to) {
            true => Ok(module),
            false => Err(no(CommandError::Rejected, NO_CONTACT)),
        }
    }

    /// Tells the other Home. Only a Home that stops waits for the answer.
    fn tell(&self, service: Service, me: &str, to: &str, signal: Signal) -> Option<Told> {
        let module = self.modules.get(&service).cloned()?;
        let (me, to) = (me.to_string(), to.to_string());
        Some(self.runtime.spawn(async move {
            if let Err(error) = module.signal(&me, &to, signal).await {
                tracing::debug!(error = error.code(), "a signal did not arrive");
            }
        }))
    }

    async fn send(&self, who: &Caller, service: Service, message: Outgoing) -> Answer {
        let Outgoing {
            to,
            subject,
            body,
            attachments,
            answers,
        } = message;
        check_message(service, subject.as_deref(), &body, &attachments)?;
        let module = self.way_to(service, &who.person, &to)?;
        let id = new_id();
        {
            let mut state = self.locked();
            state.within_limit(&who.person, self.limits.per_minute)?;
            // Noted first: `read` can overtake the answer.
            let sent = Sent {
                id: id.clone(),
                me: who.person.clone(),
                to: to.clone(),
                app: who.app.clone(),
                service,
                delivered: false,
            };
            push(&mut state.sent, sent, MAX_NOTES);
        }
        let signal = Signal::Message {
            id: id.clone(),
            service,
            subject,
            body,
            attachments,
            answers,
        };
        match module.signal(&who.person, &to, signal).await {
            Ok(Carried::Arrived) => {
                self.locked().delivered(&id);
                self.told();
            }
            Ok(Carried::OnItsWay) => {}
            Err(error) => {
                self.locked().sent.retain(|sent| sent.id != id);
                return Err(error.into());
            }
        }
        Ok(Outcome::Message(id))
    }

    async fn reply(&self, who: &Caller, reach: &Reach, id: String, body: String) -> Answer {
        let mail = {
            let state = self.locked();
            let mut mails = state.mails.iter();
            let mail = mails.find(|mail| mail.id == id && mail.me == who.person);
            mail.map(|mail| (mail.from.clone(), mail.subject.clone()))
        };
        // An app without the right to the sender does not hear who that is.
        let answered = mail.filter(|(from, _)| to_person(reach, from).is_ok());
        let Some((from, subject)) = answered else {
            return Err(match reach.whom {
                Whom::Me => no(CommandError::NoCapability, NOT_ALLOWED),
                Whom::Person(_) => no(CommandError::Rejected, "this email is not known here"),
            });
        };
        let mut subject = match subject.starts_with("Re: ") {
            true => subject,
            false => format!("Re: {subject}"),
        };
        while subject.len() > MAX_SUBJECT_BYTES {
            subject.pop();
        }
        let message = Outgoing {
            to: from,
            subject: Some(subject),
            body,
            attachments: Vec::new(),
            answers: Some(id),
        };
        self.send(who, Service::Email, message).await
    }

    async fn dial(
        &self,
        who: &Caller,
        service: Service,
        to: String,
        sends: BTreeSet<Track>,
    ) -> Answer {
        let module = self.way_to(service, &who.person, &to)?;
        let place = (who.person.clone(), new_id());
        let signal = Signal::Ring {
            session: place.1.clone(),
            service,
            camera: sends.contains(&Track::Picture),
            microphone: sends.contains(&Track::Voice),
        };
        {
            let mut state = self.locked();
            if state.in_a_call(&who.person) {
                return Err(no(CommandError::Busy, "you are in another call"));
            }
            state.within_limit(&who.person, self.limits.per_minute)?;
            let session = Session {
                service,
                peer: to.clone(),
                incoming: false,
                launch: Some(who.launch.clone()),
                rings_in: None,
                live: false,
                rung: false,
                over: false,
                sends,
                hears: BTreeSet::new(),
                frames: VecDeque::new(),
            };
            state.sessions.insert(place.clone(), session);
        }
        // Looked up again: a removal before the session was there ended nothing.
        if let Err(refusal) = self.way_to(service, &who.person, &to) {
            self.locked().sessions.remove(&place);
            return Err(refusal);
        }
        // Started before the call leaves, so an app that gives up keeps no line.
        self.ring_until(&place, self.limits.ring);
        match module.signal(&who.person, &to, signal).await {
            Ok(_) => self.locked().rung(&place),
            Err(CommandError::Busy) => {
                let busy = Event::Busy(place.1.clone());
                self.locked().end(&place, busy);
            }
            Err(error) => {
                self.locked().sessions.remove(&place);
                return Err(error.into());
            }
        }
        self.told();
        Ok(Outcome::Session(place.1))
    }

    fn ring_until(&self, place: &Place, after: Duration) {
        let (home, place) = (self.myself.clone(), place.clone());
        self.runtime.spawn(async move {
            tokio::time::sleep(after).await;
            if let Some(home) = home.upgrade() {
                home.nobody_answered(&place);
            }
        });
    }

    fn nobody_answered(&self, place: &Place) {
        let ended = {
            let mut state = self.locked();
            let event = match state.sessions.get(place) {
                Some(session) if session.live => return,
                // The other Home would have said so. It is gone.
                Some(session) if session.incoming => {
                    Event::Ended(place.1.clone(), Some(CommandError::Unreachable))
                }
                Some(_) => Event::NoAnswer(place.1.clone()),
                None => return,
            };
            state.end(place, event)
        };
        self.told();
        if let Some(session) = ended.filter(|session| !session.incoming) {
            let signal = Signal::End {
                session: place.1.clone(),
                why: None,
            };
            self.tell(session.service, &place.0, &session.peer, signal);
        }
    }

    async fn answer(
        &self,
        who: &Caller,
        reach: &Reach,
        id: String,
        sends: BTreeSet<Track>,
    ) -> Answer {
        let module = self.module(reach.service, &who.person)?;
        let place = (who.person.clone(), id);
        let signal = Signal::Answer {
            session: place.1.clone(),
            camera: sends.contains(&Track::Picture),
            microphone: sends.contains(&Track::Voice),
        };
        let peer = {
            let mut state = self.locked();
            let session = state.sessions.get_mut(&place);
            let session = session
                .filter(|it| it.incoming && !it.live)
                .ok_or_else(|| no(CommandError::Rejected, OVER))?;
            right_to(reach, session)?;
            session.live = true;
            session.launch = Some(who.launch.clone());
            session.sends = sends;
            let peer = session.peer.clone();
            let rang = session.rings_in.take();
            let mailbox = state.mailbox(&place.0, reach.service);
            mailbox.withdraw_ring(&place.1);
            // Another app that rang stops.
            if let Some(other) = rang.filter(|launch| *launch != who.launch) {
                let over = Event::Ended(place.1.clone(), None);
                mailbox.add(&peer, Owner::Launch(other), over);
            }
            peer
        };
        self.told();
        if let Err(error) = module.signal(&who.person, &peer, signal).await {
            self.locked().sessions.remove(&place);
            return Err(match error {
                CommandError::Rejected => no(error, OVER),
                error => error.into(),
            });
        }
        self.open_way(reach.service, &place, &peer);
        Ok(Outcome::Done {})
    }

    /// Under the lock, so a session that ended meanwhile gets no way.
    fn open_way(&self, service: Service, place: &Place, peer: &str) {
        let state = self.locked();
        let listens = |stream: &Stream| stream.listeners.contains_key(&place.1);
        let goes_on = state.sessions.get(place).is_some_and(|it| it.live)
            || state.streams.values().any(listens);
        if let Some(module) = self.modules.get(&service).filter(|_| goes_on) {
            module.open(&place.0, peer, &place.1);
        }
    }

    /// `hangup` for a call, `stop` for a stream, at either end.
    async fn hang_up(&self, who: &Caller, reach: &Reach, id: String) -> Answer {
        let place = (who.person.clone(), id);
        if reach.service == Service::Streaming && self.locked().streams.contains_key(&place) {
            return self.stop_stream(who, reach, &place);
        }
        let session = {
            let mut state = self.locked();
            let session = state.sessions.get(&place);
            let session = session.ok_or_else(|| no(CommandError::Rejected, OVER))?;
            right_to(reach, session)?;
            let rings_here = session.incoming && !session.live;
            if session.launch.as_ref() != Some(&who.launch) && !rings_here {
                return Err(no(CommandError::Rejected, OVER));
            }
            let session = state.sessions.remove(&place).expect("found above");
            let mailbox = state.mailbox(&place.0, session.service);
            mailbox.withdraw_ring(&place.1);
            session
        };
        if session.over {
            return Ok(Outcome::Done {});
        }
        let turned_down = session.incoming && !session.live;
        let signal = Signal::End {
            session: place.1.clone(),
            why: turned_down.then_some(CommandError::Rejected),
        };
        if let Some(module) = self.modules.get(&session.service) {
            module.close(&who.person, &session.peer, &place.1);
            // Waited for, so the next call does not find this one still there.
            let _ = module.signal(&who.person, &session.peer, signal).await;
        }
        Ok(Outcome::Done {})
    }

    async fn share_screen(&self, who: &Caller, reach: &Reach, id: String) -> Answer {
        let module = self.module(reach.service, &who.person)?;
        let place = (who.person.clone(), id);
        let peer = self.own_session(who, reach, &place)?;
        let signal = Signal::ShareScreen {
            session: place.1.clone(),
        };
        module.signal(&who.person, &peer, signal).await?;
        if let Some(session) = self.locked().sessions.get_mut(&place) {
            session.sends.insert(Track::Screen);
        }
        Ok(Outcome::Done {})
    }

    /// The other person of a session that this launch has and that goes on.
    fn own_session(&self, who: &Caller, reach: &Reach, place: &Place) -> Result<String, Refusal> {
        let state = self.locked();
        let session = state.sessions.get(place);
        let session = session
            .filter(|it| it.launch.as_ref() == Some(&who.launch) && !it.over)
            .ok_or_else(|| no(CommandError::Rejected, OVER))?;
        right_to(reach, session)?;
        match session.live {
            true => Ok(session.peer.clone()),
            false => Err(no(CommandError::Rejected, "nobody has answered yet")),
        }
    }

    fn publish(&self, who: &Caller, channel: String) -> Answer {
        check_channel(&channel)?;
        self.module(Service::Streaming, &who.person)?;
        let place = (who.person.clone(), new_id());
        let mut state = self.locked();
        let own = state
            .streams
            .iter()
            .filter(|((me, _), _)| *me == who.person);
        let names: Vec<_> = own.map(|(_, stream)| stream.channel.as_str()).collect();
        if names.contains(&channel.as_str()) || names.len() >= MAX_STREAMS {
            let words = "you already send a stream with this name, or four others";
            return Err(no(CommandError::Busy, words));
        }
        state.within_limit(&who.person, self.limits.per_minute)?;
        let stream = Stream {
            channel,
            launch: who.launch.clone(),
            window: VecDeque::new(),
            listeners: BTreeMap::new(),
        };
        state.streams.insert(place.clone(), stream);
        Ok(Outcome::Session(place.1))
    }

    fn stop_stream(&self, who: &Caller, reach: &Reach, place: &Place) -> Answer {
        allowed(reach, Whom::Me)?;
        let stream = {
            let mut state = self.locked();
            let own = |stream: &&Stream| stream.launch == who.launch;
            if state.streams.get(place).filter(own).is_none() {
                return Err(no(CommandError::Rejected, OVER));
            }
            state.streams.remove(place).expect("found above")
        };
        self.end_stream(&place.0, stream);
        Ok(Outcome::Done {})
    }

    fn end_stream(&self, me: &str, stream: Stream) -> Vec<Told> {
        let end = |(session, listener): (String, Listener)| {
            if let Some(module) = self.modules.get(&Service::Streaming) {
                module.close(me, &listener.person, &session);
            }
            let signal = Signal::End { session, why: None };
            self.tell(Service::Streaming, me, &listener.person, signal)
        };
        stream.listeners.into_iter().filter_map(end).collect()
    }

    async fn subscribe(&self, who: &Caller, publisher: String, channel: String) -> Answer {
        check_channel(&channel)?;
        let module = self.way_to(Service::Streaming, &who.person, &publisher)?;
        let place = (who.person.clone(), new_id());
        {
            let mut state = self.locked();
            let mut own = state.sessions.iter();
            let own = own.by_ref().filter(|((me, _), session)| {
                *me == who.person && session.service == Service::Streaming && !session.over
            });
            if own.count() >= MAX_STREAMS {
                return Err(no(CommandError::Busy, "you already receive four streams"));
            }
            state.within_limit(&who.person, self.limits.per_minute)?;
            // Live at once: the first frame can overtake the answer.
            let session = Session {
                service: Service::Streaming,
                peer: publisher.clone(),
                incoming: false,
                launch: Some(who.launch.clone()),
                rings_in: None,
                live: true,
                rung: true,
                over: false,
                sends: BTreeSet::new(),
                hears: BTreeSet::from([Track::Voice, Track::Picture, Track::Screen, Track::Data]),
                frames: VecDeque::new(),
            };
            state.sessions.insert(place.clone(), session);
        }
        // As in `dial`.
        if let Err(refusal) = self.way_to(Service::Streaming, &who.person, &publisher) {
            self.locked().sessions.remove(&place);
            return Err(refusal);
        }
        let signal = Signal::Subscribe {
            session: place.1.clone(),
            channel,
        };
        if let Err(error) = module.signal(&who.person, &publisher, signal).await {
            self.locked().sessions.remove(&place);
            return Err(match error {
                CommandError::Unreachable => no(error, "this stream could not be reached"),
                error => error.into(),
            });
        }
        Ok(Outcome::Session(place.1))
    }

    /// `pause` and `seek`: what the publisher's Home does for one listener.
    async fn steer(&self, who: &Caller, reach: &Reach, id: String, signal: Signal) -> Answer {
        let module = self.module(reach.service, &who.person)?;
        let place = (who.person.clone(), id);
        let peer = self.own_session(who, reach, &place)?;
        if matches!(signal, Signal::Seek { .. }) {
            // What came before belongs to the old position.
            if let Some(session) = self.locked().sessions.get_mut(&place) {
                session.frames.clear();
            }
        }
        module.signal(&who.person, &peer, signal).await?;
        Ok(Outcome::Done {})
    }

    async fn next_event(&self, who: &Caller, reach: &Reach, finished: u64) -> Answer {
        let mut news = self.news.subscribe();
        let deadline = tokio::time::Instant::now() + self.limits.wait;
        let wait = self.locked().wait(&who.launch, reach.uri());
        loop {
            news.mark_unchanged();
            let (done, next) = {
                let mut state = self.locked();
                state.still_waits(&wait)?;
                let mailbox = state.mailbox(&who.person, reach.service);
                let done = mailbox.finish(who, &reach.whom, finished);
                let next = mailbox.lend(who, &reach.whom);
                // Under the same lock, so this app hears of every end.
                if let Some((_, Event::Ringing(ring))) = &next {
                    let place = (who.person.clone(), ring.session.clone());
                    if let Some(session) = state.sessions.get_mut(&place) {
                        session.rings_in = Some(who.launch.clone());
                    }
                }
                (done, next)
            };
            for Waiting { about, event, .. } in done {
                if let Event::Received(message) = event {
                    let signal = Signal::Read { id: message.id };
                    self.tell(reach.service, &who.person, &about, signal);
                }
            }
            if let Some((number, event)) = next {
                return Ok(Outcome::Event { number, event });
            }
            self.module(reach.service, &who.person)?;
            match tokio::time::timeout_at(deadline, news.changed()).await {
                Ok(Ok(())) => {}
                _ => return Ok(Outcome::Nothing {}),
            }
        }
    }

    fn send_frame(&self, who: &Caller, reach: &Reach, id: String, frame: Frame) -> Answer {
        if frame.bytes.len() > MAX_FRAME_BYTES {
            let words = "a frame has at most 16 KiB";
            return Err(no(CommandError::Rejected, words));
        }
        let module = self.module(reach.service, &who.person)?;
        let place = (who.person.clone(), id);
        let mut state = self.locked();
        let own = |stream: &&mut Stream| {
            stream.launch == who.launch && reach.service == Service::Streaming
        };
        if let Some(stream) = state.streams.get_mut(&place).filter(own) {
            allowed(reach, Whom::Me)?;
            for (session, listener) in &stream.listeners {
                if !listener.paused {
                    module.frame(&who.person, &listener.person, session, &frame);
                }
            }
            push(&mut stream.window, frame, WINDOW);
            return Ok(Outcome::Done {});
        }
        drop(state);
        let peer = self.own_session(who, reach, &place)?;
        let state = self.locked();
        let sends = state.sessions.get(&place).map(|session| &session.sends);
        if !sends.is_some_and(|sends| sends.contains(&frame.track)) {
            let words = "this session does not send that kind of frame";
            return Err(no(CommandError::Rejected, words));
        }
        module.frame(&who.person, &peer, &place.1, &frame);
        Ok(Outcome::Done {})
    }

    async fn next_frame(&self, who: &Caller, reach: &Reach, id: String) -> Answer {
        let mut frames = self.frames.subscribe();
        let deadline = tokio::time::Instant::now() + self.limits.wait;
        let place = (who.person.clone(), id);
        let wait = self.locked().wait(&who.launch, place.1.clone());
        loop {
            frames.mark_unchanged();
            {
                let mut state = self.locked();
                state.still_waits(&wait)?;
                let session = state.sessions.get_mut(&place);
                let session = session
                    .filter(|it| it.launch.as_ref() == Some(&who.launch))
                    .ok_or_else(|| no(CommandError::Rejected, OVER))?;
                right_to(reach, session)?;
                if let Some(frame) = session.frames.pop_front() {
                    return Ok(Outcome::Frame(frame));
                }
                if session.over {
                    state.sessions.remove(&place);
                    return Err(no(CommandError::Rejected, OVER));
                }
            }
            match tokio::time::timeout_at(deadline, frames.changed()).await {
                Ok(Ok(())) => {}
                _ => return Ok(Outcome::Nothing {}),
            }
        }
    }

    /// Ends what this launch has under one right, or all of it.
    fn let_go(&self, launch: &str, only: Option<&Reach>) -> Vec<Told> {
        let ends = |right: &Reach| only.is_none_or(|only| only == right);
        let mut told = Vec::new();
        let (sessions, streams) = {
            let mut state = self.locked();
            let own = |session: &Session| {
                session.launch.as_deref() == Some(launch) && ends(&session.right())
            };
            let sessions: Vec<_> = state.sessions.extract_if(.., |_, it| own(it)).collect();
            let streams: Vec<_> = state
                .streams
                .extract_if(.., |_, stream| {
                    let service = Service::Streaming;
                    let whom = Whom::Me;
                    stream.launch == launch && ends(&Reach { service, whom })
                })
                .collect();
            for ((_, service), mailbox) in &mut state.mailboxes {
                mailbox.events.retain(|it| {
                    only.is_some() || !matches!(&it.owner, Owner::Launch(owner) if owner == launch)
                });
                for event in &mut mailbox.events {
                    event.lent.take_if(|(holder, whom)| {
                        let (service, whom) = (*service, whom.clone());
                        holder == launch && ends(&Reach { service, whom })
                    });
                }
            }
            let kept = |what: &str| only.is_some_and(|only| only.uri() != what);
            state
                .waits
                .retain(|(waiting, what), _| waiting != launch || kept(what));
            state.ring_elsewhere(launch, ends);
            (sessions, streams)
        };
        for ((me, id), session) in sessions.into_iter().filter(|(_, it)| !it.over) {
            if let Some(module) = self.modules.get(&session.service) {
                module.close(&me, &session.peer, &id);
            }
            let signal = Signal::End {
                session: id,
                why: None,
            };
            told.extend(self.tell(session.service, &me, &session.peer, signal));
        }
        for ((me, _), stream) in streams {
            told.extend(self.end_stream(&me, stream));
        }
        self.told();
        self.frames.send_modify(|()| ());
        told
    }

    fn parted(&self, me: &str, other: &str) {
        {
            let mut state = self.locked();
            for (_, stream) in state.streams.iter_mut().filter(|((it, _), _)| it == me) {
                stream.listeners.retain(|_, it| it.person != other);
            }
            let theirs =
                |((it, _), session): &(&Place, &Session)| it == me && session.peer == other;
            let gone: Vec<_> = state.sessions.iter().filter(theirs).collect();
            let gone: Vec<_> = gone
                .into_iter()
                .map(|(it, s)| (it.clone(), s.over))
                .collect();
            for (place, over) in gone {
                match over {
                    // Its app has heard of the end.
                    true => drop(state.sessions.remove(&place)),
                    false => drop(state.end(&place, Event::Ended(place.1.clone(), None))),
                }
            }
        }
        for module in self.each_module() {
            module.cut(me, other);
        }
        self.told();
        self.frames.send_modify(|()| ());
    }

    /// Asked once a session or listener that `other` wants is there. A removal
    /// between the first look and then ended nothing; one from now on ends it.
    fn still_known(&self, me: &str, other: &str, id: &str) -> Taken {
        if self.people.know_each_other(me, other) {
            return Ok(());
        }
        self.ended(me, other, id, None);
        Err(CommandError::Rejected)
    }

    /// The other side ended a session, or the way to it broke.
    fn ended(&self, me: &str, other: &str, id: &str, why: Option<CommandError>) {
        let place = (me.to_string(), id.to_string());
        let mut state = self.locked();
        let mut close = false;
        for (_, stream) in state.streams.iter_mut().filter(|((it, _), _)| it == me) {
            let theirs = |listener: &Listener| listener.person == other;
            if stream.listeners.get(id).is_some_and(theirs) {
                stream.listeners.remove(id);
                close = true;
            }
        }
        let session = state.sessions.get(&place);
        if session.is_some_and(|it| it.peer == other && !it.over) {
            let event = Event::Ended(id.to_string(), why);
            let session = state.end(&place, event).expect("found above");
            close |= session.live && session.service.is_call();
            if !session.frames.is_empty() && session.service == Service::Streaming {
                let over = Session {
                    over: true,
                    ..session
                };
                state.sessions.insert(place, over);
            }
        }
        drop(state);
        if close {
            for module in self.each_module() {
                module.close(me, other, id);
            }
        }
        self.told();
        self.frames.send_modify(|()| ());
    }
}

type Taken = Result<(), CommandError>;

fn right_to(reach: &Reach, session: &Session) -> Result<(), Refusal> {
    match *reach == session.right() {
        true => Ok(()),
        false => Err(no(CommandError::NoCapability, NOT_ALLOWED)),
    }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

impl Receiver for Inner {
    fn signal(&self, from: &str, to: &str, signal: Signal) -> Taken {
        if from == to || !self.people.know_each_other(to, from) {
            return Err(CommandError::Rejected);
        }
        let id = match &signal {
            Signal::Message { id, .. } | Signal::Read { id } => id,
            Signal::Ring { session, .. }
            | Signal::Answer { session, .. }
            | Signal::ShareScreen { session }
            | Signal::End { session, .. }
            | Signal::Subscribe { session, .. }
            | Signal::Pause { session }
            | Signal::Seek { session, .. } => session,
        };
        if !is_plain_id(id) {
            return Err(CommandError::Rejected);
        }
        let taken = match signal {
            Signal::Message {
                id,
                service,
                subject,
                body,
                attachments,
                answers,
            } => {
                let sender = from.to_string();
                let message = Message {
                    id,
                    sender,
                    subject,
                    body,
                    attachments,
                    answers: answers.filter(|id| is_plain_id(id)),
                };
                self.take_message(from, to, message, service)
            }
            Signal::Read { id } => self.take_read(from, to, &id),
            Signal::Ring {
                session,
                service,
                camera,
                microphone,
            } if service.is_call() => {
                let ring = Ring {
                    session,
                    person: from.to_string(),
                    incoming: true,
                    camera,
                    microphone,
                };
                self.take_ring(from, to, ring, service)
            }
            Signal::Ring { .. } => Err(CommandError::Rejected),
            Signal::Answer {
                session,
                camera,
                microphone,
            } => {
                let picture = camera.then_some(Track::Picture);
                let voice = microphone.then_some(Track::Voice);
                let hears = picture.into_iter().chain(voice).collect();
                self.take_answer(from, to, &session, hears)
            }
            Signal::ShareScreen { session } => self.take_screen(from, to, session),
            Signal::End { session, why } => {
                self.ended(to, from, &session, why);
                Ok(())
            }
            Signal::Subscribe { session, channel } => {
                self.take_listener(from, to, session, &channel)
            }
            Signal::Pause { session } => self.take_steering(from, to, &session, None),
            Signal::Seek { session, position } => {
                self.take_steering(from, to, &session, Some(position))
            }
        };
        self.told();
        taken
    }

    fn frame(&self, from: &str, to: &str, session: &str, frame: Frame) {
        let place = (to.to_string(), session.to_string());
        let mut state = self.locked();
        let session = state
            .sessions
            .get_mut(&place)
            .filter(|it| it.peer == from && it.live && !it.over && it.hears.contains(&frame.track));
        if let Some(session) = session.filter(|_| frame.bytes.len() <= MAX_FRAME_BYTES) {
            push(&mut session.frames, frame, MAX_FRAMES);
            drop(state);
            self.frames.send_modify(|()| ());
        }
    }

    fn lost(&self, me: &str, other: &str, session: &str) {
        self.ended(me, other, session, Some(CommandError::Unreachable));
    }
}
