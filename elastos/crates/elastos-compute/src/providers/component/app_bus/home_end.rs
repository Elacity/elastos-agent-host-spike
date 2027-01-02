//! Home's end of the bus of an app that runs in its own process.

use super::*;

/// One answer on its way to the worker. Its bytes stay counted until it is
/// written.
pub struct HomeReply {
    pub message: Vec<u8>,
    pub(super) _hold: Option<ReadHold>,
    pub(super) _line: Option<Arc<()>>,
    pub(super) _unread: Option<[OwnedSemaphorePermit; 2]>,
}

/// Unread answers of one person's apps, in KiB: one app's largest answer, one
/// more, and all that the read budget lets through.
pub(super) const UNREAD_KIB: usize = 64 * 1024;
/// What one app may use of that. The rest is always enough for the largest
/// answer to another app of the same person.
pub(super) const UNREAD_KIB_OF_ONE_APP: usize = UNREAD_KIB - MAX_MESSAGE / 1024;
/// Bus v1 calls of one person's apps that are still at work in Home.
pub(super) const OPEN_LINES: usize = 32;
/// An answer this short is a refusal or a fact about a call. It needs no room.
pub(super) const SHORT: usize = 1024;

/// What the workers of one person's apps may hold in Home, all together. One
/// person's apps cannot use up the room of another's.
pub(in super::super) struct Share {
    pub(super) unread: Arc<Semaphore>,
    pub(super) lines: Arc<Semaphore>,
}

impl Default for Share {
    fn default() -> Self {
        Self {
            unread: Arc::new(Semaphore::new(UNREAD_KIB)),
            lines: Arc::new(Semaphore::new(OPEN_LINES)),
        }
    }
}

pub type HomeJob = Pin<Box<dyn Future<Output = HomeReply> + Send>>;

/// Home's end of one app's bus.
pub struct WorkerBus {
    pub(super) state: Arc<Mutex<ComponentState>>,
    pub(super) said: Arc<OnceLock<String>>,
    pub(super) pins: Vec<String>,
    pub(super) events: Events,
    pub(super) v2: bool,
    pub(super) share: Arc<Share>,
    /// This app's part of `share.unread`.
    pub(super) unread: Arc<Semaphore>,
    pub(super) last: u64,
    /// Held by each Bus v1 line until its answer is written.
    pub(super) line: Arc<()>,
    /// The app's one wait for a message. Dropping the sender ends it.
    pub(super) waiting: Option<(u64, oneshot::Sender<()>)>,
    /// The questions of this app that wait for a person, and those of before.
    pub(super) persons: HashMap<u64, oneshot::Sender<()>>,
    /// The last wait the app gave up.
    pub(super) gave_up: u64,
    pub(super) turn: Turn,
}

/// Whether the app's code may run, as the driver of its process knows it. A v1
/// app always runs: it ends by itself soon.
pub struct Turn {
    pub(super) place: Option<Arc<Place>>,
    pub(super) at: TurnAt,
    /// The app may still say once that it stirred.
    pub(super) may_stir: bool,
    /// It said that it is at work, and not yet that this is done.
    pub(super) works: bool,
}

/// What Home has to tell the app.
pub struct Events {
    pub(super) queue: mpsc::UnboundedReceiver<Told>,
    pub(super) revoked_all: watch::Receiver<u64>,
    /// How much the app may work, as its larger screen says.
    pub(super) work: Option<watch::Receiver<crate::providers::screen::Work>>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum TurnAt {
    Runs,
    /// It was told to rest and has not answered.
    Told {
        since: tokio::time::Instant,
        now: bool,
    },
    Rests,
}

pub(super) type Finished = (Answer, Vec<u8>, Option<ReadHold>);

impl WorkerBus {
    pub(in super::super) fn new(
        state: ComponentState,
        manifest: &CapsuleManifest,
        share: Arc<Share>,
        events: mpsc::UnboundedReceiver<Told>,
        revoked_all: watch::Receiver<u64>,
        place: Option<Arc<Place>>,
    ) -> Self {
        let work = state.screen.as_ref().map(|screen| screen.work());
        if let (Some(place), Some(work)) = (&place, &work) {
            place.shown_by(work.clone());
        }
        Self {
            state: Arc::new(Mutex::new(state)),
            pins: manifest.wit_interfaces.keys().cloned().collect(),
            events: Events {
                queue: events,
                revoked_all,
                work,
            },
            share,
            unread: Arc::new(Semaphore::new(UNREAD_KIB_OF_ONE_APP)),
            v2: manifest.uses_bounded_bus(),
            last: 0,
            line: Arc::default(),
            said: Arc::default(),
            waiting: None,
            persons: HashMap::new(),
            gave_up: 0,
            turn: Turn {
                place,
                at: TurnAt::Runs,
                may_stir: false,
                works: false,
            },
        }
    }

    /// The two things that Home starts by itself: the app's turns and its
    /// events. A caller may wait for both.
    pub fn starts(&mut self) -> (&mut Turn, &mut Events) {
        (&mut self.turn, &mut self.events)
    }

    /// Whether the app rests or was told to. What comes for it waits then.
    pub fn at_rest(&self) -> bool {
        self.turn.at != TurnAt::Runs
    }

    /// Something waits for an app at rest, so it needs a place.
    pub fn wants_a_turn(&self) {
        if let Some(place) = self.turn.place.as_ref().filter(|_| self.at_rest()) {
            place.want();
        }
    }

    /// Where the app's own reason for its end arrives, if it gives one.
    pub(in super::super) fn said(&self) -> Arc<OnceLock<String>> {
        self.said.clone()
    }

    /// Whoever holds this keeps the app's place.
    pub(in super::super) fn place(&self) -> Option<Arc<Place>> {
        self.turn.place.clone()
    }

    /// The opening that owns this worker, as named by the launch response.
    pub fn opening_id(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .capsule_id
            .clone()
    }

    /// The first message. It says who the app runs for and carries no key.
    pub fn start_message(&self) -> std::result::Result<Vec<u8>, WireError> {
        let state = self.state.lock().expect("app state");
        let context = AppContext {
            principal: state.principal_id.clone(),
            capsule: state.capsule_id.clone(),
            session: state.launch.session.clone(),
            device: state.launch.device.clone(),
            cid: state.launch.cid.clone(),
            agent_did: (state.launch.is_the_agent)
                .then(|| state.launch.principal_did.clone())
                .flatten(),
            sealed: state.sealed,
            holder: (state.paid).then(|| state.launch.holder.clone().unwrap_or_default()),
            pins: self.pins.clone(),
            handles: state.form == Form::Handles,
            creators: state
                .modules
                .as_ref()
                .map_or(Vec::new(), |(parts, _)| parts.trusted_creators.clone()),
            may: self
                .turn
                .place
                .as_ref()
                .map_or(V2_GUEST_MEMORY as u64, |place| place.may() as u64),
        };
        pack(&FromHome::Start(context), &[])
    }

    /// What the worker that compiles this app is given: these bytes, which
    /// Home admitted, and the parts it checked for them.
    pub fn source(&self, app: &[u8]) -> std::result::Result<Vec<u8>, WireError> {
        let state = self.state.lock().expect("app state");
        let parts = state.modules.as_ref().map(|(parts, _)| parts.parts());
        super::super::worker::pack_source(app, parts.into_iter().flatten())
    }

    /// One message from the worker. An error is a broken worker, not a refused
    /// call: the caller ends that process.
    pub fn receive(&mut self, message: Vec<u8>) -> std::result::Result<Option<HomeJob>, WireError> {
        let (id, ask, bytes) = match unpack(message)? {
            (FromWorker::Ask { id, ask }, bytes) => (id, ask, bytes),
            (FromWorker::GaveUp { id }, _) => {
                // The question to the person goes from Inbox.
                if self.persons.remove(&id).is_some() {
                    return Ok(None);
                }
                // Once for each call. A worker that repeats it keeps Home
                // reading, and its app's own events never get their turn.
                if id <= self.gave_up || id > self.last {
                    return Err(WireError::Field("call"));
                }
                self.gave_up = id;
                // The answer may be on its way already. Then this is late.
                self.waiting.take_if(|(waiting, _)| *waiting == id);
                return Ok(None);
            }
            (FromWorker::SelectorRead {}, _) => {
                let state = self.state.lock().expect("app state");
                state
                    .queued_selectors
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                    .map_err(|_| WireError::Field("selector"))?;
                return Ok(None);
            }
            (FromWorker::Rested { holds }, _) => {
                let holds = usize::try_from(holds).ok();
                let holds = holds.filter(|holds| *holds <= V2_GUEST_MEMORY);
                let (TurnAt::Told { .. }, Some(place), Some(holds)) =
                    (self.turn.at, &self.turn.place, holds)
                else {
                    return Err(WireError::Field("rest"));
                };
                self.turn.at = TurnAt::Rests;
                self.turn.may_stir = true;
                self.turn.works = false;
                place.rested(holds);
                return Ok(None);
            }
            (FromWorker::Works {}, _) => {
                let (TurnAt::Told { now: false, .. }, false, Some(place)) =
                    (self.turn.at, self.turn.works, &self.turn.place)
                else {
                    return Err(WireError::Field("rest"));
                };
                self.turn.at = TurnAt::Runs;
                self.turn.works = true;
                place.works(true);
                return Ok(None);
            }
            (FromWorker::Idle {}, _) => {
                let was = std::mem::take(&mut self.turn.works);
                let (true, Some(place)) = (was, &self.turn.place) else {
                    return Err(WireError::Field("rest"));
                };
                place.works(false);
                return Ok(None);
            }
            (FromWorker::Stirred {}, _) => {
                if !std::mem::take(&mut self.turn.may_stir) {
                    return Err(WireError::Field("rest"));
                }
                // It may have crossed with the message that woke the app.
                if self.turn.at == TurnAt::Rests {
                    self.wants_a_turn();
                }
                return Ok(None);
            }
            (FromWorker::EndedSaying { why }, _) => {
                if why.len() > MAX_WORDS || self.said.set(why).is_err() {
                    return Err(WireError::Field("words"));
                }
                return Ok(None);
            }
        };
        if id <= self.last {
            return Err(WireError::Field("call"));
        }
        // A v1 line goes to the bridge without the grant book, so only a v1
        // app has it, and a v1 app has nothing else.
        if matches!(ask, Ask::Line {}) == self.v2 {
            return Err(WireError::Field("ask"));
        }
        // The worker links an interface only to an app that names its package.
        let package = match ask {
            Ask::Present { .. } => Some("elastos:ui@0.2"),
            Ask::Screen { .. } => Some(super::super::larger::PIN),
            Ask::SendMessage { .. } | Ask::NextMessage { .. } | Ask::Messaging { .. } => {
                Some(MESSAGING_PIN)
            }
            // The desktop of Home is drawn by a view of Home alone.
            Ask::ShowDesk {} => Some(HOME_VIEW_PIN),
            Ask::Command { .. } | Ask::Media { .. } => Some(elastos_common::command_set::PIN),
            Ask::Line {}
            | Ask::Request { .. }
            | Ask::MayInvoke { .. }
            | Ask::Invoke { .. }
            | Ask::AccessProof { .. } => None,
        };
        if package.is_some_and(|package| !self.pins.iter().any(|pin| pin == package)) {
            return Err(WireError::Field("ask"));
        }
        // Each form of an app has its own calls for messages.
        let form = match ask {
            Ask::SendMessage { .. } | Ask::NextMessage { .. } => Some(Form::Earlier),
            Ask::Messaging { .. } => Some(Form::Handles),
            _ => None,
        };
        if form.is_some_and(|form| form != self.state.lock().expect("app state").form) {
            return Err(WireError::Field("ask"));
        }
        // An app has one screen, the one it names.
        let larger = self.events.work.is_some();
        if matches!(ask, Ask::Screen { .. }) != larger
            && matches!(ask, Ask::Screen { .. } | Ask::Present { .. })
        {
            return Err(WireError::Field("ask"));
        }
        // The worker links the proof only to an app that names a paid item.
        if matches!(ask, Ask::AccessProof { .. }) && !self.state.lock().expect("app state").paid {
            return Err(WireError::Field("ask"));
        }
        let mut given_up = None;
        if ask.waits_for_a_message() {
            // The worker lets the app wait once, and says when it gave up.
            if self
                .waiting
                .as_ref()
                .is_some_and(|(_, wait)| !wait.is_closed())
            {
                return Err(WireError::Field("ask"));
            }
            let (wait, ended) = oneshot::channel();
            self.waiting = Some((id, wait));
            given_up = Some(ended);
        }
        if ask.asks_a_person() {
            // One that was answered is kept a while: its app can give it up
            // while the answer is on its way.
            if self.persons.len() >= 8 * MAX_CALLS {
                self.persons.retain(|_, wait| !wait.is_closed());
            }
            let (wait, ended) = oneshot::channel();
            self.persons.insert(id, wait);
            given_up = Some(ended);
        }
        self.last = id;
        // A v1 answer has no read hold, and a v1 guest waits for each one. The
        // second may arrive before the first is marked written; a third never.
        let line = matches!(ask, Ask::Line {}).then(|| self.line.clone());
        if line.is_some() && Arc::strong_count(&self.line) > 3 {
            return Err(WireError::Field("call"));
        }
        let state = self.state.clone();
        let share = self.share.clone();
        let own = self.unread.clone();
        // The bytes are here already. They count before any work starts.
        let input = {
            let state = state.lock().expect("app state");
            ReadHold::try_reserve(&state.reads, bytes.len())
        };
        Ok(Some(Box::pin(async move {
            let (answer, bytes, hold) = match input {
                Some(input) => match given_up {
                    None => answer(&state, &share, ask, bytes, input).await,
                    Some(mut given_up) => tokio::select! {
                        biased;
                        // The app gave up, or it ended.
                        _ = &mut given_up => {
                            let why = "this app no longer waits".into();
                            (refused(V2BusError::Denied(why)), Vec::new(), None)
                        }
                        answer = answer(&state, &share, ask, bytes, input) => answer,
                    },
                },
                None => {
                    let why = "the host read cap is already in use".into();
                    (refused(V2BusError::Unavailable(why)), Vec::new(), None)
                }
            };
            // Home knows of a stop before the worker does, and the worker ends
            // each open call when it hears of it. A refusal that got there first
            // would look like the app's own failure, so none is sent.
            if locked(&state).book_closed() {
                std::future::pending::<()>().await;
            }
            let instead = |why: V2BusError| {
                let answer = refused(why);
                pack(&FromHome::Answer { id, answer }, &[]).expect("a short refusal")
            };
            let mut message = pack(&FromHome::Answer { id, answer }, &bytes).unwrap_or_else(|_| {
                let why = "the result is over its size limit".into();
                instead(V2BusError::Invalid(why))
            });
            let mut unread = None;
            if message.len() > SHORT {
                let room = message.len().div_ceil(1024) as u32;
                // An app that has not read its answers waits for itself.
                let own = own.acquire_many_owned(room).await.expect("never closed");
                let shared = share.unread.clone().try_acquire_many_owned(room).ok();
                unread = shared.map(|shared| [own, shared]);
                if unread.is_none() {
                    let why = "too many answers wait to be read by this person's apps".into();
                    message = instead(V2BusError::Unavailable(why));
                }
            }
            HomeReply {
                message,
                _hold: hold,
                _line: line,
                _unread: unread,
            }
        })))
    }

    /// The next message Home starts. Dropping this future loses nothing.
    pub async fn next_event(&mut self) -> Vec<u8> {
        self.events.next().await
    }

    /// Events that were queued before a stop. They go out ahead of it.
    pub fn queued_events(&mut self) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| self.events.queue.try_recv().ok())
            .filter_map(event_message)
            .collect()
    }
}

pub(super) fn event_message(Told { revision, event }: Told) -> Option<Vec<u8>> {
    let (input, bytes) = input_of(event);
    pack(&FromHome::Event { revision, input }, &bytes)
        .inspect_err(|err| tracing::warn!(%err, "an app event was not delivered"))
        .ok()
}

impl Events {
    /// See [`WorkerBus::next_event`].
    pub async fn next(&mut self) -> Vec<u8> {
        loop {
            tokio::select! {
                biased;
                Ok(()) = self.revoked_all.changed() => {
                    return pack(&FromHome::RevokedAll {}, &[]).expect("a fixed record");
                }
                Some(per_second) = changed_work(&mut self.work) => {
                    return pack(&FromHome::Work { per_second }, &[]).expect("a fixed record");
                }
                Some(event) = self.queue.recv() => {
                    if let Some(message) = event_message(event) {
                        return message;
                    }
                }
                else => std::future::pending::<()>().await,
            }
        }
    }
}

impl Turn {
    /// The next message that lets the app rest or go on, when Home decides so.
    /// An error is a process that does not let its app rest: the caller ends it.
    /// Dropping this future loses nothing.
    pub async fn next(&mut self) -> std::result::Result<Vec<u8>, WireError> {
        let Some(place) = self.place.clone() else {
            return std::future::pending().await;
        };
        let (at, message) = match self.at {
            TurnAt::Runs => {
                let now = place.asked_to_rest().await;
                let since = tokio::time::Instant::now();
                (TurnAt::Told { since, now }, FromHome::Rest { now })
            }
            TurnAt::Told { since, .. } => {
                tokio::time::sleep_until(since + REST_WAIT).await;
                return Err(WireError::Field("rest"));
            }
            TurnAt::Rests => {
                let may = place.given().await as u64;
                (TurnAt::Runs, FromHome::Wake { may })
            }
        };
        self.at = at;
        Ok(pack(&message, &[]).expect("a short record"))
    }
}
