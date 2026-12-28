//! The closed list of calls that an app's Runtime may make to Home.
//!
//! An installed Home is two processes. The first one owns the person's
//! contacts and messages. It starts the second one, and apps run there. This
//! door lets the second process pass on an app's call when only the first one
//! can answer it. [`HomeCall`] is the whole list. A new entry must say which
//! right it needs, its limits and who answers it: matches without a default.
//!
//! The door is a private socket pair. The first process hands one end to the
//! child it starts, as its standard input. There is no address and no secret,
//! so nothing else can connect, and it ends with either process.
//!
//! The caller names a launch. The person, their sign-in sessions and the app
//! come from the record the first process kept when it opened that app, and
//! so does what the person allowed it. The record ends with the last of those
//! sessions, a Home lock, the app and either process.
//!
//! Two apps of Home's own release have a record too: People shows a person's
//! contacts, and Sharing what they share. Opening one is the person's yes to
//! what that app is for. That is decided by the record alone, without a
//! question, and no other record can get it.
//!
//! What Archive asks about a file needs no such record. What counts there is
//! the person's opening of the file, kept in [`super::opened_archives`].
//!
//! The first process trusts the second one to say which running app calls.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use elastos_bundle_identity::LabCid;
use elastos_runtime::capability::token::ResourceId;
use elastos_runtime::provider::ProviderRegistry;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

use super::gateway::{GatewayState, HomeLaunchTokenContext, SharingCall, SHARING_APP};
use super::opened_archives::{self, ArchiveAsk, OpenedArchives};
use super::people_app::{self, PeopleCall};
use crate::collaboration_direct_messages::app_inbox::{self, AppCall};
use crate::collaboration_discovery_runtime::CollaborationDiscoveryService;
use crate::provider_resource::SHARING_OFFERS;

/// 32 KiB of message body can take six bytes a character in JSON.
pub(super) const MAX_FRAME_BYTES: usize = 256 * 1024;
const MAX_LAUNCHES: usize = 256;
const MAX_CARDS_PER_LAUNCH: usize = 32;
const MAX_OPEN_CALLS: usize = 256;
/// Fewer, because Home may still count a call that the child has the answer to.
const MAX_CALLS_OF_APPS: usize = 128;
const SENDS_PER_MINUTE: usize = 60;
/// For all apps of one person together, so more copies send no more.
const PERSONS_SENDS_PER_MINUTE: usize = 120;
const MINUTE: Duration = Duration::from_secs(60);
/// Over the 25 s wait of `next_event`, inside the app's own 30 s deadline.
const NEXT_EVENT_TIMEOUT: Duration = Duration::from_secs(28);
/// Over the 7.5 s of `send`, inside the app's own 10 s deadline.
const SEND_TIMEOUT: Duration = Duration::from_secs(9);
/// Over the 25 s that Home may wait for news about people or work on a change,
/// inside the app's own 30 s deadline.
const PEOPLE_TIMEOUT: Duration = Duration::from_secs(28);
/// How long an app that Home is just opening waits for its record.
const RECORD_TIMEOUT: Duration = Duration::from_secs(10);
/// Home's page reads a shown app's screen every 2 s.
const LOOK_LASTS: Duration = Duration::from_secs(6);
/// For each launch. One press can be a change and a few looks at the list.
const SHARING_CALLS_PER_MINUTE: usize = 120;
/// Inside the app's own 30 s deadline. A request may have to reach another Home.
const SHARING_TIMEOUT: Duration = Duration::from_secs(28);
const MESSAGING: &str = "elastos://messaging/";
const SEND_RESOURCE: &str = crate::principal_did::MESSAGING_SEND;
const NEXT_EVENT_RESOURCE: &str = crate::principal_did::MESSAGING_NEXT_EVENT;

/// Everything an app can have asked of Home.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum HomeCall {
    Message(AppCall),
    People(PeopleCall),
    Sharing(SharingCall),
    Archive(ArchiveAsk),
}

/// What must be true before Home answers a call.
enum Right<'a> {
    /// The person allowed this launch this action on this resource.
    Allowed(&'static str, &'static str),
    /// It is Home's own app with this name.
    Own(&'static str),
    /// The person opened the file that is asked about.
    Opened(&'a ArchiveAsk),
}

impl HomeCall {
    fn right(&self) -> Right<'_> {
        match self {
            HomeCall::Message(AppCall::Send(_)) => Right::Allowed(SEND_RESOURCE, "message"),
            HomeCall::Message(AppCall::NextEvent(_)) => {
                Right::Allowed(NEXT_EVENT_RESOURCE, "message")
            }
            HomeCall::People(_) => Right::Own(people_app::NAME),
            HomeCall::Sharing(_) => Right::Own(SHARING_APP),
            HomeCall::Archive(ask) => Right::Opened(ask),
        }
    }

    /// Whether the answer can come long after the call. What let the call in is
    /// then asked again before the app gets the answer.
    fn waits(&self) -> bool {
        match self {
            HomeCall::Message(AppCall::Send(_)) => false,
            HomeCall::Message(AppCall::NextEvent(_)) => true,
            HomeCall::People(call) => !call.changes(),
            HomeCall::Sharing(SharingCall::List(_)) => true,
            HomeCall::Sharing(SharingCall::Change(_)) => false,
            HomeCall::Archive(_) => true,
        }
    }

    /// Counts the call `id` against its launch, or refuses it.
    fn within_limits(
        &self,
        id: u64,
        launch: &mut Launch,
        persons_sends: &mut VecDeque<Instant>,
    ) -> Result<(), Value> {
        match self {
            HomeCall::Message(AppCall::Send(message)) => {
                for uri in &message.attachments {
                    if !elastos_common::localhost::is_webspace_object(uri) {
                        return Err(app_inbox::bad_attachment());
                    }
                    if !allows(launch, uri, "read") {
                        return Err(refused("denied", "this app may not read an attachment"));
                    }
                }
                if !(has_room(&mut launch.sends, SENDS_PER_MINUTE)
                    && has_room(persons_sends, PERSONS_SENDS_PER_MINUTE))
                {
                    return Err(refused("busy", "too many messages in one minute"));
                }
                launch.sends.push_back(Instant::now());
                persons_sends.push_back(Instant::now());
            }
            HomeCall::Message(AppCall::NextEvent(_)) => {
                if launch.waiting.is_some() {
                    return Err(refused("busy", "this app already waits for a message"));
                }
                launch.waiting = Some(id);
            }
            HomeCall::People(call) if call.changes() => {
                if !has_room(&mut launch.sends, SENDS_PER_MINUTE) {
                    return Err(refused(
                        "busy",
                        "Too many changes in one minute. Wait a moment.",
                    ));
                }
                launch.sends.push_back(Instant::now());
            }
            HomeCall::People(_) => {}
            HomeCall::Sharing(_) => {
                if !has_room(&mut launch.sends, SHARING_CALLS_PER_MINUTE) {
                    return Err(refused("busy", "too many changes in one minute"));
                }
                launch.sends.push_back(Instant::now());
            }
            // One question about a file at a time, counted with the file.
            HomeCall::Archive(_) => {}
        }
        Ok(())
    }

    async fn answer(
        &self,
        data_dir: &Path,
        admitted: &Admitted,
        launch: &str,
        since: Instant,
        over: impl Fn() -> bool,
        looks: impl Fn() -> bool,
    ) -> Value {
        match self {
            HomeCall::People(call) => {
                let Some(state) = &admitted.gateway else {
                    return refused("unavailable", "People is not available on this Home.");
                };
                people_app::answer(state, &admitted.context, call, since, over, looks).await
            }
            HomeCall::Message(call) => {
                let asker = app_inbox::Asker {
                    person: Some(admitted.context.principal_id()),
                    app: &admitted.app,
                    launch,
                    since,
                };
                app_inbox::ask(&admitted.registry, &asker, call, over).await
            }
            HomeCall::Sharing(call) => {
                let (person, registry) = (&admitted.context, admitted.registry.clone());
                let contacts = admitted.contacts.clone();
                super::gateway::answer_sharing(data_dir, person, contacts, registry, call).await
            }
            HomeCall::Archive(ask) => {
                let (person, registry) = (&admitted.context, &admitted.registry);
                opened_archives::answer(data_dir, registry, person, ask, over).await
            }
        }
    }

    /// What the app hears when Home had the call and gave no answer.
    fn no_answer(&self) -> Value {
        match self {
            HomeCall::Message(AppCall::Send(message)) => {
                app_inbox::may_have_arrived(&message.message_id)
            }
            HomeCall::Message(AppCall::NextEvent(_)) => {
                refused("timeout", "Home gave no answer in time")
            }
            HomeCall::People(call) => refused("timeout", call.no_answer()),
            HomeCall::Sharing(SharingCall::List(_)) => {
                refused("timeout", "Home gave no answer in time. Try again.")
            }
            HomeCall::Sharing(SharingCall::Change(_)) => refused(
                "timeout",
                "Home gave no answer in time. Look at the list to see whether it changed.",
            ),
            HomeCall::Archive(_) => refused("working", "Home is still working on this archive."),
        }
    }

    fn timeout(&self) -> Duration {
        match self {
            HomeCall::Message(AppCall::Send(_)) => SEND_TIMEOUT,
            HomeCall::Message(AppCall::NextEvent(_)) | HomeCall::Archive(_) => NEXT_EVENT_TIMEOUT,
            HomeCall::People(_) => PEOPLE_TIMEOUT,
            HomeCall::Sharing(_) => SHARING_TIMEOUT,
        }
    }
}

/// What the second process may say.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum FromApps {
    Call {
        id: u64,
        launch: String,
        call: HomeCall,
    },
    /// The app no longer waits for this call.
    Cancel { id: u64 },
    /// This launch has ended.
    Ended { launch: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: u64,
    answer: Value,
}

fn has_room(sends: &mut VecDeque<Instant>, limit: usize) -> bool {
    while sends.front().is_some_and(|sent| sent.elapsed() >= MINUTE) {
        sends.pop_front();
    }
    sends.len() < limit
}

fn refused(code: &str, message: &str) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

async fn read_frame<T: DeserializeOwned>(from: &mut OwnedReadHalf) -> io::Result<T> {
    let length = from.read_u32().await? as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut frame = vec![0; length];
    from.read_exact(&mut frame).await?;
    serde_json::from_slice(&frame).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn frame(message: &impl Serialize) -> Option<Vec<u8>> {
    let body = serde_json::to_vec(message).ok()?;
    let length = u32::try_from(body.len()).ok()?;
    (body.len() <= MAX_FRAME_BYTES).then(|| [&length.to_be_bytes()[..], &body].concat())
}

/// One writer, so frames never mix. It ends when the other side is gone.
fn write_frames(mut to: OwnedWriteHalf) -> mpsc::Sender<Vec<u8>> {
    let (frames, mut waiting) = mpsc::channel::<Vec<u8>>(MAX_OPEN_CALLS);
    tokio::spawn(async move {
        while let Some(frame) = waiting.recv().await {
            if to.write_all(&frame).await.is_err() {
                break;
            }
        }
    });
    frames
}

// -- the first process ------------------------------------------------------

/// Which program a launch runs.
#[derive(Clone, PartialEq, Eq)]
enum Program {
    /// An installed app, by its bundle.
    Bundle(LabCid),
    /// One of Home's own apps, by the name of its folder in the release.
    Own(&'static str),
}

struct Launch {
    context: HomeLaunchTokenContext,
    /// Other sign-ins of the same person that opened the running app too.
    joined: Vec<HomeLaunchTokenContext>,
    program: Program,
    app_name: String,
    /// When Home's page last read the screen of this app.
    looked: Option<Instant>,
    /// What this launch was allowed and still has.
    allowed: Vec<Given>,
    sends: VecDeque<Instant>,
    /// The call that waits for this launch's next event.
    waiting: Option<u64>,
    /// Raised when the record is retired or the right to read messages is
    /// taken back. Open calls end on it.
    retired: Arc<AtomicBool>,
}

impl Launch {
    fn sign_ins(&self) -> impl Iterator<Item = &HomeLaunchTokenContext> {
        std::iter::once(&self.context).chain(&self.joined)
    }
}

/// A request as the person saw it. A later answer uses this, not a new list.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::api) struct Card {
    launch: String,
    resource: String,
    action: String,
}

impl Card {
    /// Whether a right to this lets an app do all that `other` names.
    fn includes(&self, other: &Card) -> bool {
        self.action == other.action && crate::principal_did::covers(&self.resource, &other.resource)
    }
}

/// A right that somebody gave an app. The app has it until it ends or until
/// the right is taken back.
#[derive(Clone)]
pub(in crate::api) struct Given {
    /// The child's number for the request, and later for the grant.
    id: String,
    card: Card,
    giver: String,
    words: Words,
    /// It allows nothing here any more, and the apps' Runtime has not said yet
    /// that it is gone there too.
    leaving: bool,
}

impl Given {
    /// Whoever gave a right may take it back. What belongs to the Home may be
    /// taken back by every administrator, as each of them could give it.
    fn may_be_taken_by(&self, person: &str, admin: bool) -> bool {
        use crate::principal_did::{belongs, Belongs};
        self.giver == person || (admin && belongs(&self.card.resource) == Belongs::Home)
    }

    fn is_for(&self, resource: &str, action: &str) -> bool {
        !self.leaving && self.card.resource == resource && self.card.action == action
    }
}

/// How System names an app and what it was allowed.
#[derive(Clone, Default)]
pub(in crate::api) struct Words {
    pub app: String,
    /// What the app can do with the right: "send messages to your contacts".
    pub does: String,
}

struct Home {
    registry: Arc<ProviderRegistry>,
    /// Answers about people. A Home that was only tried out has none.
    gateway: Option<GatewayState>,
    /// Home's connection to its contacts, when it has one.
    contacts: Option<CollaborationDiscoveryService>,
    /// The child that holds the other end now, and which start it is.
    child: Option<u32>,
    start: u64,
    /// Reads the child's end. Ending it closes the connection.
    serving: Option<tokio::task::AbortHandle>,
    launches: BTreeMap<String, Launch>,
    /// Launches Home has asked for and not recorded yet, and the ones that
    /// ended before that.
    launching: usize,
    ended_early: Vec<String>,
    /// Every send of a person's apps in the last minute.
    sends: BTreeMap<String, VecDeque<Instant>>,
    cards: BTreeMap<String, Card>,
    /// What launches without a record were allowed. Inbox shows their requests
    /// too, so System has to show what became of them.
    others: BTreeMap<String, Vec<Given>>,
    /// What was taken back from a launch that still runs.
    taken: Vec<Card>,
    archives: OpenedArchives,
    /// Launches whose record ended. The app may still run for a moment, and
    /// nobody is shown what it asks for.
    closed: VecDeque<String>,
}

impl Home {
    /// Ends every record and the connection to the child of this start.
    fn shut(&mut self) {
        self.others.clear();
        self.retire(|_, _| true);
        self.child = None;
        if let Some(serving) = self.serving.take() {
            serving.abort();
        }
    }

    fn retire(&mut self, ends: impl Fn(&str, &Launch) -> bool) {
        self.launches.retain(|id, launch| {
            let ends = ends(id, launch);
            if ends {
                launch.retired.store(true, Ordering::Release);
                if self.closed.len() >= MAX_LAUNCHES {
                    self.closed.pop_front();
                }
                self.closed.push_back(id.clone());
            }
            !ends
        });
        let launches = &self.launches;
        self.cards
            .retain(|_, card| launches.contains_key(&card.launch));
        let others = &self.others;
        self.taken.retain(|card| {
            launches.contains_key(&card.launch) || others.contains_key(&card.launch)
        });
    }

    /// Everything that was given to an app that runs now.
    fn given(&self) -> impl Iterator<Item = &Given> {
        let known = self.launches.values().flat_map(|launch| &launch.allowed);
        known.chain(self.others.values().flatten())
    }

    fn given_to(&mut self, launch: &str) -> Option<&mut Vec<Given>> {
        match self.launches.get_mut(launch) {
            Some(launch) => Some(&mut launch.allowed),
            None => self.others.get_mut(launch),
        }
    }
}

fn homes() -> MutexGuard<'static, BTreeMap<PathBuf, Home>> {
    static HOMES: Mutex<BTreeMap<PathBuf, Home>> = Mutex::new(BTreeMap::new());
    HOMES.lock().unwrap_or_else(|error| error.into_inner())
}

fn home_key(data_dir: &Path) -> PathBuf {
    std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf())
}

fn with_home<T>(data_dir: &Path, act: impl FnOnce(&mut Home) -> T) -> Option<T> {
    homes().get_mut(&home_key(data_dir)).map(act)
}

/// This process owns the Home in `data_dir` and answers for its messages,
/// until the guard is dropped.
pub(crate) fn host(data_dir: &Path, registry: Arc<ProviderRegistry>) -> HostedHome {
    let key = home_key(data_dir);
    let home = Home {
        registry,
        gateway: None,
        contacts: None,
        child: None,
        start: 0,
        serving: None,
        launches: BTreeMap::new(),
        launching: 0,
        ended_early: Vec::new(),
        sends: BTreeMap::new(),
        cards: BTreeMap::new(),
        others: BTreeMap::new(),
        taken: Vec::new(),
        archives: OpenedArchives::default(),
        closed: VecDeque::new(),
    };
    homes().insert(key.clone(), home);
    HostedHome(key)
}

/// This Home has started, and `state` can answer about its people.
pub(in crate::api) fn answer_people(state: &GatewayState) {
    let state = state.clone();
    with_home(&state.data_dir.clone(), |home| home.gateway = Some(state));
}

pub(crate) struct HostedHome(PathBuf);

impl HostedHome {
    /// Sharing reaches the contacts of this Home over this connection.
    pub(crate) fn with_contacts(self, contacts: Option<CollaborationDiscoveryService>) -> Self {
        with_home(&self.0, |home| home.contacts = contacts);
        self
    }
}

impl Drop for HostedHome {
    fn drop(&mut self) {
        if let Some(mut home) = homes().remove(&self.0) {
            home.shut();
        }
    }
}

/// The child's end of a new door, or `None` when this process does not own
/// the Home. The caller makes it the child's standard input.
pub(crate) fn open(data_dir: &Path) -> io::Result<Option<Opening>> {
    if !homes().contains_key(&home_key(data_dir)) {
        return Ok(None);
    }
    let (ours, theirs) = StdStream::pair()?;
    ours.set_nonblocking(true)?;
    Ok(Some(Opening {
        // The name that Home has for the folder. A person's record is kept
        // under it, also when the folder lies behind a link.
        home: data_dir.to_path_buf(),
        ours,
        theirs: Some(theirs.into()),
    }))
}

pub(crate) struct Opening {
    home: PathBuf,
    ours: StdStream,
    theirs: Option<OwnedFd>,
}

impl Opening {
    pub(crate) fn childs_end(&mut self) -> std::process::Stdio {
        match self.theirs.take() {
            Some(end) => end.into(),
            None => std::process::Stdio::null(),
        }
    }

    /// Answers the child `pid` from now on. An earlier child's calls end.
    pub(crate) fn serve(self, pid: u32) -> io::Result<()> {
        let stream = UnixStream::from_std(self.ours)?;
        let key = self.home.clone();
        with_home(&key, |home| {
            home.shut();
            home.child = Some(pid);
            home.start += 1;
            let start = home.start;
            let serving = tokio::spawn(async move {
                answer_apps(&self.home, stream).await;
                with_home(&self.home, |home| {
                    if home.start == start {
                        home.shut();
                    }
                });
            });
            home.serving = Some(serving.abort_handle());
        });
        Ok(())
    }
}

/// Reads calls until the child is gone or says something that is not on the
/// closed list. A cancelled call ends by itself. An event it had already got
/// stays lent to its launch, which gets it again when it asks again.
async fn answer_apps(data_dir: &Path, stream: UnixStream) {
    let (mut from, to) = stream.into_split();
    let frames = write_frames(to);
    let mut open_calls: BTreeMap<u64, Arc<AtomicBool>> = BTreeMap::new();
    while let Ok(message) = read_frame::<FromApps>(&mut from).await {
        // A finished call has dropped its own copy of the flag.
        open_calls.retain(|_, cancelled| Arc::strong_count(cancelled) > 1);
        match message {
            FromApps::Call { id, launch, call } => {
                let frames = frames.clone();
                if open_calls.len() >= MAX_OPEN_CALLS || open_calls.contains_key(&id) {
                    break;
                }
                let cancelled = Arc::new(AtomicBool::new(false));
                open_calls.insert(id, cancelled.clone());
                let data_dir = data_dir.to_path_buf();
                tokio::spawn(async move {
                    let answer = answer_call(&data_dir, &launch, call, cancelled, id).await;
                    if let Some(frame) = frame(&Answer { id, answer }) {
                        let _ = frames.send(frame).await;
                    }
                });
            }
            FromApps::Cancel { id } => {
                if let Some(cancelled) = open_calls.remove(&id) {
                    cancelled.store(true, Ordering::Release);
                    end_wait(data_dir, id);
                }
            }
            FromApps::Ended { launch } => {
                with_home(data_dir, |home| {
                    let unknown = !home.launches.contains_key(&launch);
                    if home.launching > 0 && unknown && home.ended_early.len() < MAX_LAUNCHES {
                        home.ended_early.push(launch.clone());
                    }
                    home.others.remove(&launch);
                    home.retire(|id, _| id == launch);
                });
            }
        }
    }
    for cancelled in open_calls.into_values() {
        cancelled.store(true, Ordering::Release);
    }
}

/// Home is asking the child to open an app. Until this is dropped, a request
/// from an app that Home does not know yet is not shown to anyone.
pub(in crate::api) struct Launching(PathBuf);

pub(in crate::api) fn launching(data_dir: &Path) -> Launching {
    with_home(data_dir, |home| home.launching += 1);
    Launching(data_dir.to_path_buf())
}

impl Drop for Launching {
    fn drop(&mut self) {
        with_home(&self.0, |home| {
            home.launching = home.launching.saturating_sub(1);
            if home.launching == 0 {
                home.ended_early.clear();
            }
        });
    }
}

/// The apps of Home's own release that call through this door, by their folder.
pub(in crate::api) fn own_app(name: &str) -> Option<&'static str> {
    [people_app::NAME, SHARING_APP]
        .into_iter()
        .find(|own| *own == name)
}

/// Remembers who opened one of Home's own apps that call through this door.
/// Only the launch of the app in Home's own release calls this.
pub(in crate::api) fn record_own_launch(
    data_dir: &Path,
    launch: &str,
    name: &str,
    context: &HomeLaunchTokenContext,
) {
    if let Some(own) = own_app(name).filter(|_| !launch.is_empty()) {
        insert_launch(
            data_dir,
            launch,
            Program::Own(own),
            own.to_string(),
            context,
        );
    }
}

/// Home's page read the screen of the person's own `app`. It asks for the one
/// opening that it shows, by its launch, or for the app by its name.
pub(in crate::api) fn looked_at(data_dir: &Path, person: &str, app: &str) {
    with_home(data_dir, |home| {
        for (id, launch) in &mut home.launches {
            let own = launch.program == Program::Own(people_app::NAME);
            let shown = app == people_app::NAME || app == id;
            if own && shown && launch.context.principal_id() == person {
                launch.looked = Some(Instant::now());
            }
        }
    });
}

/// Remembers who opened an app. Only Home's own launch by bundle calls this,
/// after it checked the person, with the id the child answered.
pub(in crate::api) fn record_launch(
    data_dir: &Path,
    launch: &str,
    cid: &str,
    context: &HomeLaunchTokenContext,
) {
    let app = cid
        .parse::<LabCid>()
        .map_err(|_| "the bundle id is not valid".to_string())
        .and_then(|cid| {
            let name = crate::runtime::accepted_bundle_name(data_dir, &cid)
                .map_err(|refusal| refusal.to_string())?;
            Ok((cid, name))
        });
    let (cid, app_name) = match app {
        Ok(app) if !launch.is_empty() => app,
        Ok(_) => return,
        Err(why) => {
            tracing::warn!(%why, "messages are not available to this app");
            return;
        }
    };
    insert_launch(data_dir, launch, Program::Bundle(cid), app_name, context);
}

fn insert_launch(
    data_dir: &Path,
    launch: &str,
    program: Program,
    app_name: String,
    context: &HomeLaunchTokenContext,
) {
    with_home(data_dir, |home| {
        // Opening a running app again answers its old id. The same person
        // keeps what they allowed, also from another window; anyone else
        // starts with nothing.
        if let Some(running) = home.launches.get_mut(launch) {
            if running.context.root == context.root && running.program == program {
                if !running.sign_ins().any(|known| known == context) {
                    running.joined.push(context.clone());
                }
                return;
            }
            home.retire(|id, _| id == launch);
        }
        if home.ended_early.iter().any(|id| id == launch) {
            return;
        }
        if home.launches.len() >= MAX_LAUNCHES {
            tracing::warn!("messages are not available to this app: too many apps are open");
            return;
        }
        home.launches.insert(
            launch.to_string(),
            Launch {
                context: context.clone(),
                joined: Vec::new(),
                program,
                app_name,
                looked: None,
                allowed: Vec::new(),
                sends: VecDeque::new(),
                waiting: None,
                retired: Arc::default(),
            },
        );
    });
}

/// How a request from a launch of this Home is shown.
pub(in crate::api) enum Shown {
    /// Not an app that Home opened by its bundle.
    Unknown,
    /// Not to be shown or answered: it is about another person's messages, or
    /// the request is not one that can be answered as it stands.
    Hidden,
    /// The app's name from the record, for somebody who may answer.
    Theirs(String),
}

/// One request as the child lists it now.
pub(in crate::api) struct Request<'a> {
    pub id: &'a str,
    pub launch: &'a str,
    pub resource: &'a str,
    pub action: &'a str,
}

impl Request<'_> {
    fn card(&self) -> Card {
        Card {
            launch: self.launch.to_string(),
            resource: self.resource.to_string(),
            action: self.action.to_string(),
        }
    }
}

/// Forgets cards whose request is no longer open.
pub(in crate::api) fn keep_cards(data_dir: &Path, open: &[&str]) {
    with_home(data_dir, |home| {
        home.cards.retain(|id, _| open.contains(&id.as_str()))
    });
}

/// What is only about the person who opened the app is theirs alone, and so
/// are their messages. The files of a person and what belongs to the Home are
/// answered by somebody else, whoever opened the app. Inbox decides by whom
/// before it asks here.
fn may_see(record: &Launch, principal_id: &str, resource: &str) -> bool {
    use crate::principal_did::{belongs, Belongs};
    let openers = record.context.principal_id() == principal_id;
    match belongs(resource) {
        Belongs::Folder(_) => true,
        Belongs::Home => openers || !resource.starts_with(MESSAGING),
        Belongs::Asker => openers,
        Belongs::Nobody => false,
    }
}

/// Whether this person opened the app of this launch.
pub(crate) fn opened_by(data_dir: &Path, launch: &str, principal_id: &str) -> bool {
    with_home(data_dir, |home| {
        let launch = home.launches.get(launch);
        launch.is_some_and(|launch| launch.context.principal_id() == principal_id)
    })
    .unwrap_or(false)
}

/// Keeps the request as this person now sees it. Inbox asks this when it
/// shows a request and again when the person answers it, so a request that
/// changed in between is not answered.
pub(in crate::api) fn show_card(
    data_dir: &Path,
    principal_id: &str,
    request: &Request<'_>,
) -> Shown {
    with_home(data_dir, |home| show_in(home, principal_id, request)).unwrap_or(Shown::Unknown)
}

fn show_in(home: &mut Home, principal_id: &str, request: &Request<'_>) -> Shown {
    let Some(record) = home.launches.get(request.launch) else {
        let closed = home.closed.iter().any(|id| id == request.launch);
        return match home.launching {
            0 if !closed => Shown::Unknown,
            _ => Shown::Hidden,
        };
    };
    if !may_see(record, principal_id, request.resource) {
        return Shown::Hidden;
    }
    // No answer can give an app the right that is the Sharing app's own.
    if crate::principal_did::covers(request.resource, SHARING_OFFERS) {
        return Shown::Hidden;
    }
    // One card is one operation: a pattern over messages is not shown.
    let names_one = [SEND_RESOURCE, NEXT_EVENT_RESOURCE].contains(&request.resource);
    if request.resource.starts_with(MESSAGING) && !(names_one && request.action == "message") {
        return Shown::Hidden;
    }
    let card = request.card();
    let name = record.app_name.clone();
    let of_launch = home.cards.values().filter(|c| c.launch == card.launch);
    let full = of_launch.count() >= MAX_CARDS_PER_LAUNCH;
    match home.cards.get(request.id) {
        Some(seen) if *seen == card => Shown::Theirs(name),
        None if !full => {
            home.cards.insert(request.id.to_string(), card);
            Shown::Theirs(name)
        }
        _ => Shown::Hidden,
    }
}

/// The request, taken for this person's answer to it: shown and taken in one
/// step, so another look at Inbox cannot come between. `None` when it is not
/// theirs to answer.
pub(in crate::api) fn take_card(
    data_dir: &Path,
    principal_id: &str,
    request: &Request<'_>,
    words: Words,
) -> Option<Given> {
    let shown = with_home(data_dir, |home| {
        let shown = show_in(home, principal_id, request);
        // A refused answer leaves the card as it was shown.
        if matches!(shown, Shown::Theirs(_)) {
            home.cards.remove(request.id);
        }
        shown
    });
    (!matches!(shown, Some(Shown::Hidden))).then(|| Given {
        id: request.id.to_string(),
        card: request.card(),
        giver: principal_id.to_string(),
        words,
        leaving: false,
    })
}

/// The person approved this. Its launch may do what the card named, and
/// nothing else. An approval that is given again stands once.
pub(in crate::api) fn allow(data_dir: &Path, given: &Given) {
    with_home(data_dir, |home| {
        let launch = &given.card.launch;
        let allowed = match home.launches.get_mut(launch) {
            Some(launch) => &mut launch.allowed,
            // It ended while the person answered.
            None if home.closed.contains(launch) => return,
            None => home.others.entry(launch.clone()).or_default(),
        };
        allowed.retain(|right| right.id != given.id);
        allowed.push(given.clone());
        home.taken.retain(|card| *card != given.card);
    });
}

/// Nobody knows whether this approval reached the app. It counts for nothing
/// here, and stays in System until the apps' Runtime says that it is gone.
pub(in crate::api) fn doubt(data_dir: &Path, given: &Given) {
    with_home(data_dir, |home| {
        for right in home.given_to(&given.card.launch).into_iter().flatten() {
            right.leaving |= right.id == given.id;
        }
    });
}

/// The apps' Runtime said that these grants are gone.
pub(in crate::api) fn confirm_gone(data_dir: &Path, grants: &[String]) {
    with_home(data_dir, |home| {
        let known = home.launches.values_mut().map(|launch| &mut launch.allowed);
        for allowed in known.chain(home.others.values_mut()) {
            allowed.retain(|right| !grants.contains(&right.id));
        }
    });
}

/// Whether the app had just this right, it was taken back, and no other right
/// that the app has includes it.
pub(in crate::api) fn was_taken_back(data_dir: &Path, request: &Request<'_>) -> bool {
    let card = request.card();
    with_home(data_dir, |home| {
        let mut given = home.given().map(|right| &right.card);
        home.taken.contains(&card)
            && !given.any(|right| right.launch == card.launch && right.includes(&card))
    })
    .unwrap_or(false)
}

/// One running app and what this person can take back from it.
pub(in crate::api) struct AppRights {
    pub launch: String,
    pub app: String,
    pub opened_by_another: bool,
    pub rights: Vec<ShownRight>,
}

pub(in crate::api) struct ShownRight {
    pub id: String,
    pub does: String,
    pub unfinished: bool,
}

/// The running apps that this person opened, and those of other people that
/// have a right which this person can take back.
pub(in crate::api) fn rights_of(data_dir: &Path, person: &str, admin: bool) -> Vec<AppRights> {
    let named = |allowed: &[Given]| {
        let mut names = allowed.iter().map(|right| &right.words.app);
        names.find(|name| !name.is_empty()).cloned()
    };
    let mut apps = with_home(data_dir, |home| {
        let mut apps = Vec::new();
        for (id, launch) in &home.launches {
            let rights = shown_once(&launch.allowed, person, admin);
            let opened = launch.context.principal_id() == person;
            // Home's own apps have what they are for, and nobody gave it.
            let installed = matches!(launch.program, Program::Bundle(_));
            if (opened && installed) || !rights.is_empty() {
                apps.push(AppRights {
                    launch: id.clone(),
                    app: named(&launch.allowed).unwrap_or(format!("{:?}", launch.app_name)),
                    opened_by_another: !opened,
                    rights,
                });
            }
        }
        for (id, allowed) in &home.others {
            let rights = shown_once(allowed, person, admin);
            if !rights.is_empty() {
                apps.push(AppRights {
                    launch: id.clone(),
                    app: named(allowed).unwrap_or("An app".into()),
                    opened_by_another: false,
                    rights,
                });
            }
        }
        apps
    })
    .unwrap_or_default();
    apps.sort_by(|a, b| (&a.app, &a.launch).cmp(&(&b.app, &b.launch)));
    apps
}

/// The rights without repeats: an app can ask twice for the same thing.
fn shown_once(allowed: &[Given], person: &str, admin: bool) -> Vec<ShownRight> {
    let mut seen: Vec<&Given> = Vec::new();
    for right in allowed {
        let same = |it: &&Given| it.card == right.card && it.leaving == right.leaving;
        if right.may_be_taken_by(person, admin) && !seen.iter().any(same) {
            seen.push(right);
        }
    }
    let shown = |right: &Given| ShownRight {
        id: right.id.clone(),
        does: right.words.does.clone(),
        unfinished: right.leaving,
    };
    seen.into_iter().map(shown).collect()
}

/// What `take_back` ended here.
#[derive(Default)]
pub(in crate::api) struct TakenBack {
    /// Every grant that gave the right, for the apps' Runtime to end. None when
    /// there is no such right, or it is not this person's to take back.
    pub grants: Vec<String>,
    /// The app keeps another right that includes this one, in its words.
    pub still: Option<String>,
    /// The other rights that the app keeps to a part of this one, in their
    /// words.
    pub parts: Vec<String>,
}

/// The person takes one right back. It counts here at once, for every copy of
/// the app that the same person has open. Asked again, it names the grants
/// that are not confirmed yet. A wait for messages ends with the right to read
/// them, and what the app held is free for another app.
pub(in crate::api) fn take_back(
    data_dir: &Path,
    person: &str,
    admin: bool,
    launch: &str,
    right: &str,
) -> TakenBack {
    with_home(data_dir, |home| {
        let mut held = home.given_to(launch)?.iter();
        let right = held.find(|it| it.id == right && it.may_be_taken_by(person, admin))?;
        let (card, again) = (right.card.clone(), right.leaving);
        let same = |it: &Given| it.card.resource == card.resource && it.card.action == card.action;
        let copy_of = home.launches.get(launch);
        let copy_of = copy_of.map(|it| (it.program.clone(), it.context.root.clone()));
        let mut taken = TakenBack::default();
        let mut end = |allowed: &mut Vec<Given>| {
            let before = taken.grants.len();
            for it in allowed.iter_mut() {
                // A new approval of the same right stands for itself.
                if same(it) && it.may_be_taken_by(person, admin) && (it.leaving || !again) {
                    it.leaving = true;
                    taken.grants.push(it.id.clone());
                }
            }
            for it in allowed.iter().filter(|it| !it.leaving) {
                let does = &it.words.does;
                if it.card.includes(&card) {
                    taken.still.get_or_insert_with(|| does.clone());
                } else if card.includes(&it.card) && !taken.parts.contains(does) {
                    taken.parts.push(does.clone());
                }
            }
            taken.grants.len() > before
        };
        let mut ended = Vec::new();
        for (id, copy) in &mut home.launches {
            let is_copy = copy_of.as_ref().is_some_and(|(program, root)| {
                copy.program == *program && copy.context.root == *root
            });
            if !(is_copy && end(&mut copy.allowed)) {
                continue;
            }
            ended.push(id.clone());
            if card.resource == NEXT_EVENT_RESOURCE && !again {
                copy.retired.store(true, Ordering::Release);
                copy.retired = Arc::default();
            }
        }
        if let Some(allowed) = home.others.get_mut(launch) {
            if end(allowed) {
                ended.push(launch.to_string());
            }
        }
        for launch in ended {
            let card = Card {
                launch,
                ..card.clone()
            };
            if !home.taken.contains(&card) {
                home.taken.push(card);
            }
        }
        Some(taken)
    })
    .flatten()
    .unwrap_or_default()
}

/// A session, a passkey, a publisher or an app is no longer accepted. Ends
/// the launches this is true for.
pub(crate) fn retire_ended(data_dir: &Path) {
    let open: Vec<_> = with_home(data_dir, |home| {
        let launches = home.launches.iter();
        launches
            .map(|(id, launch)| {
                let sign_ins = launch.sign_ins().cloned().collect::<Vec<_>>();
                (id.clone(), sign_ins, launch.program.clone())
            })
            .collect()
    })
    .unwrap_or_default();
    // The files are read without holding the record.
    for (ended, sign_ins, program) in open {
        if standing_sign_in(data_dir, &sign_ins, &program).is_none() {
            // Not one that another window has opened meanwhile.
            let still = |launch: &Launch| launch.sign_ins().eq(&sign_ins);
            with_home(data_dir, |home| {
                home.retire(|id, launch| id == ended && still(launch))
            });
        }
    }
}

/// The one of these sign-ins that ends last, and when it ends. `None` when
/// each one has ended, or when Home would not accept the app now. The launch
/// of an own app has checked its files, and they run until it ends.
fn standing_sign_in(
    data_dir: &Path,
    sign_ins: &[HomeLaunchTokenContext],
    program: &Program,
) -> Option<(HomeLaunchTokenContext, u64)> {
    let ends = |context| {
        Some((
            context,
            super::gateway::home_session_expiry(data_dir, context)?,
        ))
    };
    let (context, last) = sign_ins
        .iter()
        .filter_map(ends)
        .max_by_key(|(_, ends)| *ends)?;
    let accepted = match program {
        Program::Bundle(cid) => crate::runtime::accepted_bundle_name(data_dir, cid).is_ok(),
        Program::Own(_) => true,
    };
    accepted.then(|| (context.clone(), last))
}

/// Home was locked, or its owner was replaced.
pub(crate) fn retire_all(data_dir: &Path) {
    with_home(data_dir, |home| {
        home.others.clear();
        home.retire(|_, _| true);
        home.archives.clear();
    });
}

/// The archives people opened in this process's Home. A new second process
/// does not end them: the first app that is opened starts it.
pub(super) fn with_archives<T>(
    data_dir: &Path,
    act: impl FnOnce(&mut OpenedArchives) -> T,
) -> Option<T> {
    with_home(data_dir, |home| act(&mut home.archives))
}

fn allows(launch: &Launch, resource: &str, action: &str) -> bool {
    launch.allowed.iter().any(|right| {
        let pattern = ResourceId::new(right.card.resource.as_str());
        !right.leaving && right.card.action == action && ResourceId::new(resource).matches(&pattern)
    })
}

fn is_allowed(launch: &Launch, (resource, action): (&str, &str)) -> bool {
    let mut allowed = launch.allowed.iter();
    allowed.any(|right| right.is_for(resource, action))
}

fn has_right(launch: &Launch, call: &HomeCall) -> bool {
    match call.right() {
        Right::Allowed(resource, action) => is_allowed(launch, (resource, action)),
        Right::Own(name) => launch.program == Program::Own(name),
        Right::Opened(_) => false,
    }
}

fn not_allowed() -> Value {
    refused("denied", "the person did not allow this app that")
}

/// The launches of this process's Homes that may read messages now.
pub(crate) fn readers() -> Vec<String> {
    let homes = homes();
    let launches = homes.values().flat_map(|home| &home.launches);
    launches
        .filter(|(_, launch)| is_allowed(launch, (NEXT_EVENT_RESOURCE, "message")))
        .map(|(id, _)| id.clone())
        .collect()
}

struct Admitted {
    registry: Arc<ProviderRegistry>,
    gateway: Option<GatewayState>,
    contacts: Option<CollaborationDiscoveryService>,
    context: HomeLaunchTokenContext,
    app: String,
    retired: Arc<AtomicBool>,
    session_ends: u64,
}

/// The sign-in under which the person opened this file, and when it ends.
fn opener(data_dir: &Path, ask: &ArchiveAsk) -> Option<(HomeLaunchTokenContext, u64)> {
    let openers = with_archives(data_dir, |archives| archives.openers(ask))?;
    // The files are read without holding the record.
    openers.into_iter().find_map(|context| {
        let ends = super::gateway::home_session_expiry(data_dir, &context)?;
        Some((context, ends))
    })
}

/// Whether this launch may do this now, by the record and by the files: under
/// which sign-in, and when that ends. A launch that is over is retired.
fn standing(
    data_dir: &Path,
    id: &str,
    call: &HomeCall,
) -> Result<(HomeLaunchTokenContext, u64), Value> {
    if let Right::Opened(ask) = call.right() {
        return opener(data_dir, ask).ok_or_else(opened_archives::not_opened);
    }
    let not_opened = || refused("denied", "this app was not opened from Home");
    let (sign_ins, program, allowed) = with_home(data_dir, |home| {
        let launch = home.launches.get(id)?;
        let sign_ins = launch.sign_ins().cloned().collect::<Vec<_>>();
        Some((sign_ins, launch.program.clone(), has_right(launch, call)))
    })
    .flatten()
    .ok_or_else(not_opened)?;
    let Some(sign_in) = standing_sign_in(data_dir, &sign_ins, &program) else {
        let still = |launch: &Launch| launch.sign_ins().eq(&sign_ins);
        with_home(data_dir, |home| {
            home.retire(|ended, launch| ended == id && still(launch))
        });
        return Err(not_opened());
    };
    match allowed {
        true => Ok(sign_in),
        false => Err(not_allowed()),
    }
}

/// Whether the app of this call is open and may not make it any more.
fn is_withdrawn(data_dir: &Path, launch: &str, call: &HomeCall) -> bool {
    let Right::Allowed(resource, action) = call.right() else {
        return false;
    };
    with_home(data_dir, |home| {
        let launch = home.launches.get(launch);
        launch.is_some_and(|launch| !is_allowed(launch, (resource, action)))
    })
    .unwrap_or(false)
}

/// Lets a call in that may be made now and is inside its limits.
fn admit(
    data_dir: &Path,
    id: u64,
    launch: &str,
    call: &HomeCall,
    cancelled: &AtomicBool,
) -> Result<Admitted, Value> {
    if let Right::Opened(ask) = call.right() {
        let opened = opener(data_dir, ask).ok_or_else(opened_archives::not_opened)?;
        let registry = with_home(data_dir, |home| home.registry.clone());
        return Ok(Admitted {
            registry: registry.ok_or_else(opened_archives::not_opened)?,
            gateway: None,
            contacts: None,
            context: opened.0,
            app: opened_archives::ARCHIVE_APP.into(),
            retired: Arc::default(),
            session_ends: opened.1,
        });
    }
    let sign_in = standing(data_dir, launch, call)?;
    let_in(data_dir, id, launch, call, cancelled, sign_in)
}

/// The second half of `admit`. The files were read without holding the record,
/// so the person can have taken the right back since: the right counts as it is
/// when the call takes its place.
fn let_in(
    data_dir: &Path,
    id: u64,
    launch: &str,
    call: &HomeCall,
    cancelled: &AtomicBool,
    (context, session_ends): (HomeLaunchTokenContext, u64),
) -> Result<Admitted, Value> {
    with_home(data_dir, |home| {
        // A cancelled call takes no place. One that is cancelled after this
        // gives its place back in `end_wait`.
        if cancelled.load(Ordering::Acquire) {
            return Some(Err(refused("stopped", "this call has ended")));
        }
        let launch = home.launches.get_mut(launch)?;
        if !has_right(launch, call) {
            return Some(Err(not_allowed()));
        }
        let person = launch.context.principal_id().to_string();
        let sends = home.sends.entry(person).or_default();
        Some(call.within_limits(id, launch, sends).map(|()| Admitted {
            registry: home.registry.clone(),
            gateway: home.gateway.clone(),
            contacts: home.contacts.clone(),
            context,
            app: match &launch.program {
                Program::Bundle(cid) => cid.to_string(),
                Program::Own(name) => name.to_string(),
            },
            retired: launch.retired.clone(),
            session_ends,
        }))
    })
    .flatten()
    .unwrap_or_else(|| Err(refused("denied", "this app was not opened from Home")))
}

/// The call `id` waits no longer, so its launch may wait again.
fn end_wait(data_dir: &Path, id: u64) {
    with_home(data_dir, |home| {
        for launch in home.launches.values_mut() {
            launch.waiting.take_if(|waiting| *waiting == id);
        }
    });
}

/// An own app can ask before Home has written down who opened it: its launch is
/// answered only when it runs. One that runs since an earlier sign-in has lost
/// its record with that, and gets a new one in the same way.
async fn wait_for_record(data_dir: &Path, launch: &str, over: impl Fn() -> bool) {
    let since = Instant::now();
    let not_yet = || {
        with_home(data_dir, |home| {
            home.launching > 0 && !home.launches.contains_key(launch)
        })
        .unwrap_or(false)
    };
    while not_yet() && !over() && since.elapsed() < RECORD_TIMEOUT {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn answer_call(
    data_dir: &Path,
    launch: &str,
    call: HomeCall,
    cancelled: Arc<AtomicBool>,
    id: u64,
) -> Value {
    // The checks below count too, so Home's limit ends before the child's.
    let since = Instant::now();
    if matches!(call.right(), Right::Own(_)) {
        wait_for_record(data_dir, launch, || cancelled.load(Ordering::Acquire)).await;
    }
    // The checks read files.
    let call = Arc::new(call);
    let checked = tokio::task::spawn_blocking({
        let (data_dir, launch, call) = (data_dir.to_path_buf(), launch.to_string(), call.clone());
        let cancelled = cancelled.clone();
        move || {
            // Another app whose session ran out holds no event back.
            if matches!(*call, HomeCall::Message(AppCall::NextEvent(_))) {
                retire_ended(&data_dir);
            }
            admit(&data_dir, id, &launch, &call, &cancelled)
        }
    });
    let unavailable = |_| Err(refused("unavailable", "this is not available on this Home"));
    let admitted = match checked.await.unwrap_or_else(unavailable) {
        Ok(admitted) => admitted,
        Err(refusal) => return refusal,
    };
    let ended = || {
        admitted.retired.load(Ordering::Acquire) || crate::auth::now_ts() >= admitted.session_ends
    };
    let over = || cancelled.load(Ordering::Acquire) || ended();
    let looks = || {
        with_home(data_dir, |home| home.launches.get(launch)?.looked)
            .flatten()
            .is_some_and(|looked| looked.elapsed() < LOOK_LASTS)
    };
    let mut answer = call
        .answer(data_dir, &admitted, launch, since, over, looks)
        .await;
    if !call.waits() {
        return answer;
    }
    if answer["status"] == "ok" {
        // The answer came after a wait. The app gets it only if all that let
        // the call in is still true. If not, the launch is no reader any
        // more, and an event is the next one again.
        let still = tokio::task::spawn_blocking({
            let (data_dir, launch, call) =
                (data_dir.to_path_buf(), launch.to_string(), call.clone());
            move || standing(&data_dir, &launch, &call).is_ok()
        });
        if !still.await.unwrap_or(false) || ended() {
            answer = match *call {
                HomeCall::Archive(_) => opened_archives::not_opened(),
                _ => refused("stopped", "this app may no longer read this"),
            };
        }
    }
    // The app is open, so it hears why its wait ended and can ask again.
    if answer["code"] == "stopped" && is_withdrawn(data_dir, launch, &call) {
        answer = refused("denied", "this right was taken back");
    }
    // Before the answer: the app may ask again as soon as it has it.
    end_wait(data_dir, id);
    answer
}

/// The same for an app that runs in this process, beside its Home.
pub(crate) async fn ask_here(
    data_dir: &Path,
    launch: &str,
    call: HomeCall,
    stopped: impl Fn() -> bool,
) -> Value {
    static CALLS: AtomicU64 = AtomicU64::new(1 << 63);
    let id = CALLS.fetch_add(1, Ordering::Relaxed);
    let no_answer = call.no_answer();
    let (timeout, cancelled) = (call.timeout(), Arc::new(AtomicBool::new(false)));
    let ended = async {
        while !stopped() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    let answer = answer_call(data_dir, launch, call, cancelled.clone(), id);
    let answer = tokio::select! {
        answer = tokio::time::timeout(timeout, answer) => answer.unwrap_or(no_answer),
        () = ended => refused("stopped", "this app is stopping"),
    };
    cancelled.store(true, Ordering::Release);
    answer
}

// -- the second process -----------------------------------------------------

type OpenCalls = Arc<Mutex<Option<BTreeMap<u64, oneshot::Sender<Value>>>>>;

/// This process's end of the door.
struct Entrance {
    frames: mpsc::Sender<Vec<u8>>,
    /// `None` once Home is gone. No call starts after that.
    calls: OpenCalls,
    next: AtomicU64,
}

/// `None` inside: Home started this process without a door, so it is shut.
static ENTRANCE: OnceLock<Option<Entrance>> = OnceLock::new();

/// Marks this process as one that Home started, and takes the door from its
/// standard input when there is one. Programs started from here inherit an
/// empty standard input instead.
pub fn enter_from_home() -> io::Result<()> {
    let door = std::io::stdin().as_fd().try_clone_to_owned()?;
    let nothing = std::fs::File::open("/dev/null")?;
    // SAFETY: both descriptors are open, and replacing descriptor 0 with
    // /dev/null leaves a valid standard input behind.
    if unsafe { libc::dup2(nothing.as_raw_fd(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let door = StdStream::from(door);
    // Only a connected socket has a peer. Anything else is not a door.
    let entrance = match door.peer_addr() {
        Ok(_) => Some(Entrance::new(door)?),
        Err(_) => None,
    };
    let _ = ENTRANCE.set(entrance);
    Ok(())
}

impl Entrance {
    fn new(door: StdStream) -> io::Result<Self> {
        door.set_nonblocking(true)?;
        let (mut from, to) = UnixStream::from_std(door)?.into_split();
        let calls: OpenCalls = Arc::new(Mutex::new(Some(BTreeMap::new())));
        let open = calls.clone();
        tokio::spawn(async move {
            while let Ok(Answer { id, answer }) = read_frame(&mut from).await {
                let waiting = lock(&open).as_mut().and_then(|calls| calls.remove(&id));
                if let Some(waiting) = waiting {
                    let _ = waiting.send(answer);
                }
            }
            lock(&open).take();
        });
        Ok(Self {
            frames: write_frames(to),
            calls,
            next: AtomicU64::new(0),
        })
    }

    fn say(&self, message: &FromApps) -> Option<()> {
        self.frames.try_send(frame(message)?).ok()
    }

    /// For news that must arrive: when there is no room now, it waits for
    /// some. Each call and each launch has one such message.
    fn say_surely(&self, message: &FromApps) {
        use mpsc::error::TrySendError::{Closed, Full};
        let Some(frame) = frame(message) else { return };
        match self.frames.try_send(frame) {
            Ok(()) | Err(Closed(_)) => {}
            Err(Full(frame)) => {
                let frames = self.frames.clone();
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    runtime.spawn(async move { frames.send(frame).await });
                }
            }
        }
    }

    /// `None` when Home never got the call. When it did and gives no answer,
    /// because it is slow or gone, the call says what that means.
    async fn ask(&self, launch: &str, call: HomeCall) -> Option<Value> {
        let (timeout, no_answer) = (call.timeout(), call.no_answer());
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        {
            let mut calls = lock(&self.calls);
            let calls = calls.as_mut()?;
            if calls.len() >= MAX_CALLS_OF_APPS {
                return Some(refused("busy", "too many apps ask at the same time"));
            }
            calls.insert(id, answer);
        }
        let _open = OpenCall { entrance: self, id };
        self.say(&FromApps::Call {
            id,
            launch: launch.to_string(),
            call,
        })?;
        match tokio::time::timeout(timeout, answered).await {
            Ok(Ok(answer)) => Some(answer),
            _ => Some(no_answer),
        }
    }
}

fn lock(calls: &OpenCalls) -> MutexGuard<'_, Option<BTreeMap<u64, oneshot::Sender<Value>>>> {
    calls.lock().unwrap_or_else(|error| error.into_inner())
}

/// Tells Home when a call ends here without its answer.
struct OpenCall<'a> {
    entrance: &'a Entrance,
    id: u64,
}

impl Drop for OpenCall<'_> {
    fn drop(&mut self) {
        let open = lock(&self.entrance.calls)
            .as_mut()
            .and_then(|calls| calls.remove(&self.id));
        if open.is_some() {
            self.entrance.say_surely(&FromApps::Cancel { id: self.id });
        }
    }
}

/// Whether Home started this process. Then only [`ask_home`] can answer what
/// is on the list. Any other Runtime holds the contacts itself.
pub(crate) fn home_is_elsewhere() -> bool {
    ENTRANCE.get().is_some()
}

/// What Archive asks about a file its person opened. Home answers it, in
/// this process or in the one that started it.
pub(crate) async fn ask_about_archive(
    data_dir: &Path,
    launch: &str,
    ask: ArchiveAsk,
    stopped: impl Fn() -> bool,
) -> Value {
    if home_is_elsewhere() {
        return ask_home(launch, HomeCall::Archive(ask), stopped).await;
    }
    let answer = answer_call(data_dir, launch, HomeCall::Archive(ask), Arc::default(), 0);
    unless_stopped(answer, stopped).await
}

async fn unless_stopped(answer: impl Future<Output = Value>, stopped: impl Fn() -> bool) -> Value {
    let ended = async {
        while !stopped() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        answer = answer => answer,
        () = ended => refused("stopped", "this app is stopping"),
    }
}

/// Passes one call of a running app on to Home.
pub(crate) async fn ask_home(launch: &str, call: HomeCall, stopped: impl Fn() -> bool) -> Value {
    let unavailable = || refused("unavailable", "this is not available on this Home");
    let Some(Some(entrance)) = ENTRANCE.get() else {
        return unavailable();
    };
    let answer = async { entrance.ask(launch, call).await.unwrap_or_else(unavailable) };
    unless_stopped(answer, stopped).await
}

/// Tells Home that a launch ended here, so its record ends too.
pub(crate) fn launch_ended(launch: &str) {
    if let Some(Some(entrance)) = ENTRANCE.get() {
        entrance.say_surely(&FromApps::Ended {
            launch: launch.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::gateway::gateway_tests::resident_launch::{
        approve, signed_in_owner, stage, stager,
    };
    use crate::api::gateway::gateway_tests::test_state;
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};

    /// Takes every message, gives the one event it has, and notes each call.
    #[derive(Default)]
    struct Messages {
        calls: Mutex<Vec<Value>>,
        event: Mutex<Option<Value>>,
    }

    #[async_trait::async_trait]
    impl Provider for Messages {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".into()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["elastos"]
        }

        fn name(&self) -> &'static str {
            "home-door-test"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.calls.lock().unwrap().push(request.clone());
            Ok(match request["op"].as_str() {
                Some("app_send") => json!({"status": "ok", "data": {"message_id": "m-1"}}),
                _ => match self.event.lock().unwrap().take() {
                    Some(event) => json!({"status": "ok", "data": event}),
                    None => json!({"status": "empty"}),
                },
            })
        }
    }

    /// A Home with an owner, an approved publisher, one app of theirs that
    /// is open as `app-1`, and a door to a child. Its folder lies behind
    /// a link, as on a computer whose files are on another disk.
    struct Fixture {
        _root: tempfile::TempDir,
        dir: PathBuf,
        owner: HomeLaunchTokenContext,
        cid: String,
        messages: Arc<Messages>,
        child: Arc<Entrance>,
        _home: HostedHome,
    }

    impl Fixture {
        async fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("disk/home")).unwrap();
            std::os::unix::fs::symlink("disk", root.path().join("link")).unwrap();
            let dir = root.path().join("link/home");
            let owner = signed_in_owner(&dir);
            approve(&dir, true);
            let stager = stager(&dir).await;
            let cid = stage(&stager, &dir, "chat", true).await;
            let messages = Arc::new(Messages::default());
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("collaboration-direct", messages.clone())
                .await
                .unwrap();
            let _home = host(&dir, registry);
            let child = Arc::new(child(&dir, 1));
            record_launch(&dir, "app-1", &cid, &owner);
            Self {
                _root: root,
                dir,
                owner,
                cid,
                messages,
                child,
                _home,
            }
        }

        fn dir(&self) -> &Path {
            &self.dir
        }

        /// Another sign-in of the same person.
        fn signs_in_on_a_phone(&self) -> HomeLaunchTokenContext {
            let state = crate::auth::load_auth_state(self.dir()).unwrap();
            let laptop = self.owner.session_id();
            let mut sign_ins = state.sessions.into_iter().map(|stored| stored.grant);
            let mut grant = sign_ins.find(|g| g.session_id == laptop).unwrap();
            (grant.session_id, grant.grant_id) = ("auth:phone".into(), "grant:phone".into());
            crate::auth::store_session_grant(self.dir(), grant).unwrap();
            let mut phone = self.owner.clone();
            (phone.session_id, phone.grant_id) = ("auth:phone".into(), "grant:phone".into());
            phone
        }

        fn show(&self, person: &str, id: &str, launch: &str, what: (&str, &str)) -> Shown {
            let (resource, action) = what;
            let request = Request {
                id,
                launch,
                resource,
                action,
            };
            show_card(self.dir(), person, &request)
        }

        /// The request of `launch`, taken for the person's answer.
        fn take(&self, person: &str, id: &str, launch: &str, what: (&str, &str)) -> Option<Given> {
            let (resource, action) = what;
            let request = Request {
                id,
                launch,
                resource,
                action,
            };
            let words = Words {
                app: String::new(),
                does: format!("{action} {resource}"),
            };
            take_card(self.dir(), person, &request, words)
        }

        /// The owner sees the request of `launch` and approves it.
        fn allow(&self, launch: &str, resource: &str, action: &str) {
            let id = format!("{launch} {resource}");
            let (person, what) = (self.owner.principal_id(), (resource, action));
            for _look in 0..2 {
                let shown = self.show(person, &id, launch, what);
                assert!(matches!(shown, Shown::Theirs(name) if name == "chat"));
            }
            allow(self.dir(), &self.take(person, &id, launch, what).unwrap());
        }

        /// What System shows this person of a launch: each right with whether
        /// it is unfinished.
        fn rights(&self, person: &str, admin: bool, launch: &str) -> Option<Vec<(String, bool)>> {
            let apps = rights_of(self.dir(), person, admin);
            let app = apps.into_iter().find(|app| app.launch == launch)?;
            let rights = app.rights.into_iter();
            Some(rights.map(|it| (it.id, it.unfinished)).collect())
        }

        /// The owner takes a right back, and the apps' Runtime confirms it.
        fn take_back(&self, launch: &str, id: &str) -> TakenBack {
            let taken = take_back(self.dir(), self.owner.principal_id(), false, launch, id);
            confirm_gone(self.dir(), &taken.grants);
            taken
        }

        /// An event arrives for the person's apps.
        fn arrives(&self) {
            let event = json!({"kind": "received", "message_id": "m-7"});
            *self.messages.event.lock().unwrap() = Some(event);
        }

        /// Whether `launch` of this Home may hold an event now.
        fn is_reader(&self, launch: &str) -> bool {
            let homes = homes();
            let home = &homes[&home_key(self.dir())];
            let reads = (NEXT_EVENT_RESOURCE, "message");
            let launch = home.launches.get(launch);
            launch.is_some_and(|launch| is_allowed(launch, reads))
        }

        async fn send(&self, launch: &str) -> Value {
            self.child.ask(launch, message(&[])).await.unwrap()
        }

        fn asked(&self) -> usize {
            self.messages.calls.lock().unwrap().len()
        }
    }

    fn childs_stream(data_dir: &Path, pid: u32) -> StdStream {
        let mut opening = open(data_dir).unwrap().unwrap();
        let end = StdStream::from(opening.theirs.take().unwrap());
        opening.serve(pid).unwrap();
        end
    }

    fn child(data_dir: &Path, pid: u32) -> Entrance {
        Entrance::new(childs_stream(data_dir, pid)).unwrap()
    }

    fn message(attachments: &[&str]) -> HomeCall {
        let message = json!({
            "message_id": "m-1", "to": "p", "body": "hi", "attachments": attachments,
        });
        HomeCall::Message(AppCall::Send(serde_json::from_value(message).unwrap()))
    }

    fn next_event() -> HomeCall {
        HomeCall::Message(AppCall::NextEvent(Default::default()))
    }

    fn code(answer: &Value) -> &str {
        answer["code"].as_str().unwrap_or("none")
    }

    /// A request's name is brought to its one spelling before it is stored,
    /// and this file compares the exact text. So every name written here must
    /// come through unchanged. The names are read from this file, so a new
    /// one is judged too: a missing entry in `ELASTOS_NETWORK_NAMES` turns it
    /// into a `localhost://` name and fails here.
    #[test]
    fn every_name_of_the_door_keeps_its_spelling() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api/home_door.rs");
        let source = std::fs::read_to_string(file).unwrap();
        let (product, _) = source.split_once("\nmod tests {").unwrap();
        // The names of its rights stand beside the question whom they ask.
        let rights = include_str!("../principal_did.rs");
        let rights = rights
            .lines()
            .filter(|line| line.starts_with("pub(crate) const MESSAGING_"));
        let product = [product].into_iter().chain(rights).collect::<String>();
        let mut names: Vec<&str> = (product.split("\"elastos://").skip(1))
            .map(|rest| rest.split('"').next().unwrap())
            .collect();
        assert!(names.len() >= 3, "{names:?}");
        let calls = [message(&[]), next_event()];
        for call in &calls {
            let Right::Allowed(resource, _) = call.right() else {
                panic!("a message needs what its person allowed");
            };
            let name = resource.strip_prefix("elastos://").unwrap();
            assert!(names.contains(&name), "{resource} is not written here");
        }
        names.sort_unstable();
        for name in names {
            let uri = format!("elastos://{name}");
            let kept = elastos_common::localhost::canonicalize_resource_uri(&uri);
            assert_eq!(kept, uri, "add this name to ELASTOS_NETWORK_NAMES");
        }
    }

    /// The owner with the folder that their choices are kept in.
    fn with_a_folder(home: &Fixture) -> HomeLaunchTokenContext {
        let owner = &home.owner;
        let dir = home.dir();
        HomeLaunchTokenContext::resolved(
            crate::auth::ResolvedPrincipalRoot::resolve(dir, dir, owner.principal_id()).unwrap(),
            owner.session_id().to_string(),
            owner.proof_binding_id().map(str::to_string),
            owner.grant_id().to_string(),
        )
    }

    fn sharing(operation: &str, request: Value) -> HomeCall {
        HomeCall::Sharing(SharingCall::read(operation, &request).unwrap())
    }

    /// Opening Sharing is the yes to its own two calls. An app from a bundle
    /// has neither, whatever it asks for, and no card can give it one.
    #[tokio::test]
    async fn only_the_sharing_app_reads_and_changes_what_its_person_shares() {
        let home = Fixture::new().await;
        let owner = with_a_folder(&home);
        record_own_launch(home.dir(), "sharing-1", SHARING_APP, &owner);
        let name = elastos_common::localhost::canonicalize_resource_uri(SHARING_OFFERS);
        assert_eq!(name, SHARING_OFFERS);
        let list = || sharing("list", json!({}));
        let answer = home.child.ask("sharing-1", list()).await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        assert_eq!(answer["data"]["people"], json!([]));

        std::fs::create_dir_all(home.dir().join("bin")).unwrap();
        std::fs::write(home.dir().join("bin/model-provider"), "").unwrap();
        let change = |selected: bool| {
            let offer = json!({"offer_id": "local:provider:model", "section": "mine",
                "selected": selected});
            sharing("change", offer)
        };
        let shared = async || {
            let answer = home.child.ask("sharing-1", list()).await.unwrap();
            let mine = answer["data"]["mine"].as_array().unwrap().clone();
            assert_eq!(mine.len(), 1, "{answer}");
            mine[0]["shared"].as_bool().unwrap()
        };
        assert!(!shared().await);
        let answer = home.child.ask("sharing-1", change(true)).await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        assert!(shared().await);

        // The other app has messages allowed, and that is all it can have.
        home.allow("app-1", SEND_RESOURCE, "message");
        for (launch, call) in [
            ("app-1", list()),
            ("app-1", change(false)),
            ("app-9", list()),
            ("sharing-1", message(&[])),
            ("sharing-1", next_event()),
        ] {
            let answer = home.child.ask(launch, call).await.unwrap();
            assert_eq!(code(&answer), "denied", "{launch}");
        }
        let person = home.owner.principal_id();
        for resource in [
            SHARING_OFFERS,
            "elastos://services/offers",
            "localhost://services/*",
        ] {
            for action in ["read", "write"] {
                let shown = home.show(person, "r-1", "app-1", (resource, action));
                assert!(matches!(shown, Shown::Hidden), "{resource}");
            }
        }
        assert!(shared().await, "nobody else changed it");

        // It ends with the sign-in, like every other launch.
        retire_all(home.dir());
        let answer = home.child.ask("sharing-1", list()).await.unwrap();
        assert_eq!(code(&answer), "denied");
    }

    /// Sharing asks as soon as it runs. Home opened it and will hear its launch
    /// in a moment, so the call waits for that and for nothing else.
    #[tokio::test]
    async fn a_call_of_sharing_waits_while_home_is_opening_it() {
        let home = Fixture::new().await;
        let owner = with_a_folder(&home);
        let list = || sharing("list", json!({}));
        let opening = launching(home.dir());
        let asked = home.child.ask("sharing-2", list());
        let recorded = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            record_own_launch(home.dir(), "sharing-2", SHARING_APP, &owner);
        };
        let (answer, ()) = tokio::join!(asked, recorded);
        assert_eq!(answer.unwrap()["status"], "ok");
        // The person signs in again and opens the app that still runs.
        retire_all(home.dir());
        let asked = home.child.ask("sharing-2", list());
        let recorded = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            record_own_launch(home.dir(), "sharing-2", SHARING_APP, &owner);
        };
        let (answer, ()) = tokio::join!(asked, recorded);
        assert_eq!(answer.unwrap()["status"], "ok");
        drop(opening);
        let started = Instant::now();
        let answer = home.child.ask("sharing-3", list()).await.unwrap();
        assert_eq!(code(&answer), "denied");
        assert!(
            started.elapsed() < RECORD_TIMEOUT,
            "nothing is being opened"
        );
    }

    /// Nothing is allowed until the person approves it, and then only what
    /// the card named, for that launch. The person comes from the record.
    #[tokio::test]
    async fn a_launch_may_do_only_what_its_person_approved() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        assert_eq!(code(&home.send("app-1").await), "denied");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        assert_eq!(code(&home.send("app-1").await), "denied");
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.asked(), 0);
        assert_eq!(home.send("app-1").await["data"]["message_id"], "m-1");
        for launch in ["app-2", "app-3", ""] {
            assert_eq!(code(&home.send(launch).await), "denied");
        }
        let asked = home.messages.calls.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0]["principal_id"], home.owner.principal_id());
        assert_eq!(asked[0]["app"], home.cid);
        assert_eq!(asked[0]["launch"], "app-1");
    }

    /// Another person sees no card for this app. A request that changes
    /// after it was shown is hidden, and an approval allows what was shown.
    #[tokio::test]
    async fn a_card_belongs_to_the_person_and_the_launch_it_was_shown_for() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let (send, next) = ((SEND_RESOURCE, "message"), (NEXT_EVENT_RESOURCE, "message"));
        let hidden = |shown| matches!(shown, Shown::Hidden);
        assert!(hidden(home.show("person:b", "r-1", "app-1", send)));
        assert!(!hidden(home.show(owner, "r-1", "app-1", next)));
        assert!(hidden(home.show(owner, "r-1", "app-1", send)));
        assert!(hidden(home.show("person:b", "r-1", "app-1", next)));
        // An answer is held to the same: only the owner, only as it was shown.
        // A refused one changes nothing, so asking twice does not help.
        for (person, what) in [("person:b", next), (owner, send), (owner, send)] {
            assert!(home.take(person, "r-1", "app-1", what).is_none());
        }
        let given = home.take(owner, "r-1", "app-1", next).unwrap();
        allow(home.dir(), &given);
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert!(!hidden(home.show(owner, "r-2", "app-1", send)));
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert_eq!(home.asked(), 0);
    }

    /// The child closes a request before Home hears that it was approved. A
    /// look at Inbox in between forgets the card, and the approval holds. When
    /// nobody knows whether it got there, it allows nothing and stays in view.
    #[tokio::test]
    async fn another_look_at_inbox_does_not_undo_an_approval() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        home.show(owner, "r-1", "app-1", (SEND_RESOURCE, "message"));
        let given = home.take(owner, "r-1", "app-1", (SEND_RESOURCE, "message"));
        let given = given.unwrap();
        keep_cards(home.dir(), &[]);
        allow(home.dir(), &given);
        assert_eq!(home.send("app-1").await["status"], "ok");
        doubt(home.dir(), &given);
        assert_eq!(code(&home.send("app-1").await), "denied");
        let shown = |unfinished| Some(vec![("r-1".to_string(), unfinished)]);
        assert_eq!(home.rights(owner, false, "app-1"), shown(true));
        // The request is still open, and the person approves it again. It is
        // one right, in force, and it can be taken back at once.
        allow(home.dir(), &given);
        assert_eq!(home.rights(owner, false, "app-1"), shown(false));
        assert_eq!(home.send("app-1").await["status"], "ok");
        assert_eq!(home.take_back("app-1", "r-1").grants, ["r-1"]);
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert_eq!(home.rights(owner, false, "app-1"), Some(vec![]));
    }

    /// The next call is refused, an open wait ends, and the app keeps what was
    /// not taken back. Another approval is a new one.
    #[tokio::test]
    async fn a_person_takes_one_right_back_from_a_running_app() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let send = (SEND_RESOURCE, "message");
        home.allow("app-1", SEND_RESOURCE, "message");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        // The app asked twice to send. It is one right, by two grants.
        allow(
            home.dir(),
            &home.take(owner, "again", "app-1", send).unwrap(),
        );
        let first = format!("app-1 {SEND_RESOURCE}");
        let reads = format!("app-1 {NEXT_EVENT_RESOURCE}");
        let [sends, next] = [&first, &reads].map(|id| (id.clone(), false));
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [sends.clone(), next.clone()]);
        for (person, launch, right) in [
            ("person:b", "app-1", first.as_str()),
            (owner, "app-2", &first),
            (owner, "app-1", "no such right"),
        ] {
            for admin in [false, true] {
                let none = take_back(home.dir(), person, admin, launch, right);
                assert!(none.grants.is_empty(), "{person} {launch} {right}");
            }
        }
        assert_eq!(home.send("app-1").await["status"], "ok");

        let asks_again = Request {
            id: "new",
            launch: "app-1",
            resource: SEND_RESOURCE,
            action: "message",
        };
        assert!(!was_taken_back(home.dir(), &asks_again));
        let gone = take_back(home.dir(), owner, false, "app-1", &first);
        assert_eq!(gone.grants, [first.as_str(), "again"]);
        assert_eq!(gone.still, None);
        assert_eq!(code(&home.send("app-1").await), "denied");
        // The apps' Runtime did not confirm. System shows it, and the person
        // can try again. An approval in between is a right of its own.
        let unfinished = (first.clone(), true);
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [unfinished.clone(), next.clone()]);
        assert!(!was_taken_back(home.dir(), &asks_again), "not yet");
        allow(home.dir(), &home.take(owner, "new", "app-1", send).unwrap());
        let new = ("new".to_string(), false);
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [unfinished, next.clone(), new.clone()]);
        assert_eq!(home.send("app-1").await["status"], "ok");
        let more = home.take_back("app-1", &first);
        assert_eq!(more.grants, gone.grants);
        assert_eq!(more.still.unwrap(), format!("message {SEND_RESOURCE}"));
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [next.clone(), new]);
        assert!(home.take_back("app-1", &first).grants.is_empty());
        assert_eq!(home.take_back("app-1", "new").grants, ["new"]);
        assert!(was_taken_back(home.dir(), &asks_again));
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert!(home.is_reader("app-1"), "the other right stays");

        let wait = wait_in(&home).await;
        assert_eq!(home.take_back("app-1", &reads).grants.len(), 1);
        let why = ended(wait).await.unwrap();
        assert_eq!(why, refused("denied", "this right was taken back"));
        assert!(!home.is_reader("app-1"));
        let again = home.child.ask("app-1", next_event()).await.unwrap();
        assert_eq!(code(&again), "denied");
        home.allow("app-1", SEND_RESOURCE, "message");
        assert!(!was_taken_back(home.dir(), &asks_again));
        assert_eq!(home.send("app-1").await["status"], "ok");
        assert_eq!(home.rights(owner, false, "app-1").unwrap(), [sends]);
    }

    /// Home reads files between its first look at a call and its place. A right
    /// that is taken back in between lets no message out and starts no wait,
    /// and a new approval can be used at once.
    #[tokio::test]
    async fn a_right_taken_back_while_home_reads_its_files_lets_no_call_in() {
        let home = Fixture::new().await;
        for (call, name) in [
            (message(&[]), SEND_RESOURCE),
            (next_event(), NEXT_EVENT_RESOURCE),
        ] {
            let enter = |sign_in| {
                let_in(
                    home.dir(),
                    7,
                    "app-1",
                    &call,
                    &AtomicBool::new(false),
                    sign_in,
                )
            };
            home.allow("app-1", name, "message");
            let looked = standing(home.dir(), "app-1", &call).unwrap();
            home.take_back("app-1", &format!("app-1 {name}"));
            let refusal = enter(looked.clone()).err().expect("the right is gone");
            assert_eq!(code(&refusal), "denied");
            home.allow("app-1", name, "message");
            assert!(enter(looked).is_ok(), "nothing keeps the place");
        }
    }

    /// Two copies of one app are open. A right that is taken back from one is
    /// gone from both, and a copy that is opened later, or after the apps'
    /// Runtime was started again, does not have it either.
    #[tokio::test]
    async fn a_right_that_is_taken_back_is_gone_from_every_copy() {
        let mut home = Fixture::new().await;
        let phone = home.signs_in_on_a_phone();
        record_launch(home.dir(), "app-2", &home.cid, &phone);
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        for launch in ["app-1", "app-2"] {
            home.allow(launch, SEND_RESOURCE, "message");
            assert_eq!(home.send(launch).await["status"], "ok");
        }
        let id = |launch: &str| format!("{launch} {SEND_RESOURCE}");
        let taken = home.take_back("app-2", &id("app-2"));
        assert_eq!(taken.grants, [id("app-1"), id("app-2")]);
        // Opening it again from another window gives nothing back.
        record_launch(home.dir(), "app-1", &home.cid, &phone);
        record_launch(home.dir(), "app-3", &home.cid, &home.owner);
        for launch in ["app-1", "app-2", "app-3"] {
            assert_eq!(code(&home.send(launch).await), "denied", "{launch}");
        }
        home.child = Arc::new(child(home.dir(), 2));
        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        assert_eq!(code(&home.send("app-1").await), "denied");
        let owner = home.owner.principal_id();
        assert_eq!(home.rights(owner, false, "app-1"), Some(vec![]));
    }

    /// Whoever gave a right takes it back, and every administrator what belongs
    /// to the Home. Nobody else reads that the app has it. An app without a
    /// record of its opening is in System from its first approval to its end.
    #[tokio::test]
    async fn a_right_is_shown_to_who_may_take_it_back() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let photo = ("localhost://WebSpaces/Photos/a.png", "read");
        let file = ("localhost://Users/other-folder/a.md", "read");
        for (id, what) in [("photo", photo), ("file", file)] {
            for launch in ["app-1", "unknown"] {
                let id = format!("{launch} {id}");
                let given = home.take("person:b", &id, launch, what).unwrap();
                allow(home.dir(), &given);
            }
        }
        for launch in ["app-1", "unknown"] {
            let [photo, file] = ["photo", "file"].map(|id| (format!("{launch} {id}"), false));
            let opened = (launch == "app-1").then(Vec::new);
            assert_eq!(home.rights(owner, false, launch), opened, "{launch}");
            let admins = home.rights("person:c", true, launch).unwrap();
            assert_eq!(admins, std::slice::from_ref(&photo));
            let givers = home.rights("person:b", false, launch).unwrap();
            assert_eq!(givers, [photo.clone(), file.clone()]);
            let apps = rights_of(home.dir(), "person:b", false);
            let app = apps.iter().find(|app| app.launch == launch).unwrap();
            assert_eq!(app.opened_by_another, launch == "app-1");
            for (person, admin) in [(owner, true), ("person:c", true), (owner, false)] {
                let none = take_back(home.dir(), person, admin, launch, &file.0);
                assert!(none.grants.is_empty());
            }
            let taken = take_back(home.dir(), "person:c", true, launch, &photo.0);
            assert_eq!(taken.grants, [photo.0.as_str()]);
            confirm_gone(home.dir(), &taken.grants);
            let givers = home.rights("person:b", false, launch).unwrap();
            assert_eq!(givers, [file]);
        }
        let ended = FromApps::Ended {
            launch: "unknown".into(),
        };
        home.child.say(&ended).unwrap();
        // A call behind it on the same way is answered when it was read.
        home.send("app-1").await;
        assert_eq!(home.rights("person:b", true, "unknown"), None);
    }

    /// Another right that the app keeps can include the one that is gone. The
    /// person hears that, because the app goes on as before.
    #[tokio::test]
    async fn a_wider_right_that_stays_is_named() {
        let home = Fixture::new().await;
        for (resource, action) in [
            ("localhost://WebSpaces/Photos/a.png", "read"),
            ("localhost://WebSpaces/Photos/*", "write"),
            ("localhost://WebSpaces/*", "read"),
        ] {
            home.allow("app-1", resource, action);
        }
        let photo = "app-1 localhost://WebSpaces/Photos/a.png";
        let taken = home.take_back("app-1", photo);
        assert_eq!(taken.grants, [photo]);
        assert_eq!(taken.still.unwrap(), "read localhost://WebSpaces/*");
        let wide = home.take_back("app-1", "app-1 localhost://WebSpaces/*");
        assert_eq!(wide.still, None);
        assert!(wide.parts.is_empty(), "to write is another right");
    }

    /// The app keeps its rights to a part of what is gone. The person hears
    /// which, because the app goes on with those.
    #[tokio::test]
    async fn the_narrower_rights_that_stay_are_named() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let folder = "localhost://WebSpaces/Photos/*";
        let [a, b] = ["a", "b"].map(|name| format!("localhost://WebSpaces/Photos/{name}.png"));
        home.allow("app-1", SEND_RESOURCE, "message");
        for resource in [folder, &a, "localhost://WebSpaces/Notes/a.md"] {
            home.allow("app-1", resource, "read");
        }
        // The other copy of the app has one of them too.
        for resource in [&a, &b] {
            home.allow("app-2", resource, "read");
        }
        let taken = home.take_back("app-1", &format!("app-1 {folder}"));
        assert_eq!(taken.still, None);
        assert_eq!(taken.parts, [format!("read {a}"), format!("read {b}")]);
        let sends = async |attached: &str| home.child.ask("app-1", message(&[attached])).await;
        assert_eq!(sends(&a).await.unwrap()["status"], "ok");
        assert_eq!(code(&sends(&b).await.unwrap()), "denied");
        let last = home.take_back("app-1", &format!("app-1 {a}"));
        assert_eq!((last.still, last.parts), (None, vec![]));
        assert_eq!(code(&sends(&a).await.unwrap()), "denied");
    }

    /// Inbox calls a right taken back only when the app cannot do it now: not
    /// while another right of this very app includes it.
    #[tokio::test]
    async fn a_right_inside_another_one_is_not_called_taken_back() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let [photo, folder] = ["a.png", "*"].map(|it| format!("localhost://WebSpaces/Photos/{it}"));
        let id = |resource: &str| format!("app-1 {resource}");
        let asks_again = |launch: &str, resource: &str| {
            let request = Request {
                id: "new",
                launch,
                resource,
                action: "read",
            };
            was_taken_back(home.dir(), &request)
        };
        for launch in ["app-1", "app-2"] {
            home.allow(launch, &photo, "read");
        }
        home.allow("app-1", &folder, "read");
        home.allow("app-1", "localhost://WebSpaces/*", "write");
        let taken = home.take_back("app-1", &id(&photo));
        assert_eq!(taken.still.unwrap(), format!("read {folder}"));
        assert!(!asks_again("app-1", &photo), "the folder includes it");
        assert!(asks_again("app-2", &photo), "the other copy has no folder");
        home.take_back("app-1", &id(&folder));
        assert!(asks_again("app-1", &photo));
        // A right to a part does not let the app do the whole.
        home.allow("app-1", &photo, "read");
        assert!(!asks_again("app-1", &photo));
        assert!(asks_again("app-1", &folder));
    }

    /// One card never stands for sending and reading together.
    #[tokio::test]
    async fn a_pattern_over_messages_is_never_shown() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        for what in [
            ("elastos://messaging/inbox/*", "message"),
            ("elastos://messaging/*", "message"),
            (SEND_RESOURCE, "admin"),
        ] {
            assert!(matches!(
                home.show(owner, "r-1", "app-1", what),
                Shown::Hidden
            ));
        }
        home.allow("app-1", "elastos://*", "message");
        assert_eq!(code(&home.send("app-1").await), "denied");
    }

    /// One app cannot crowd out the requests of another, and requests that
    /// are no longer open make room.
    #[tokio::test]
    async fn cards_are_bounded_for_each_launch() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let owner = home.owner.principal_id();
        let what = ("localhost://WebSpaces/Photos/a.png", "read");
        let shown =
            |id: &str, launch| matches!(home.show(owner, id, launch, what), Shown::Theirs(_));
        for index in 0..MAX_CARDS_PER_LAUNCH {
            assert!(shown(&format!("r-{index}"), "app-1"));
        }
        assert!(!shown("one more", "app-1"));
        assert!(shown("other", "app-2"));
        keep_cards(home.dir(), &["r-0"]);
        assert!(shown("one more", "app-1"));
    }

    /// Between the child's start of an app and Home's record of it, its
    /// request is shown to nobody, and an app that already ended gets no
    /// record.
    #[tokio::test]
    async fn an_app_is_unknown_to_everyone_until_home_recorded_it() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let send = (SEND_RESOURCE, "message");
        let before = home.show(owner, "r-1", "app-2", send);
        assert!(matches!(before, Shown::Unknown));
        let opening = launching(home.dir());
        let during = home.show(owner, "r-1", "app-2", send);
        assert!(matches!(during, Shown::Hidden));
        let launch = "app-2".to_string();
        home.child.say(&FromApps::Ended { launch }).unwrap();
        for _ in 0..200 {
            if with_home(home.dir(), |home| home.ended_early.len()) == Some(1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        drop(opening);
        let after = home.show(owner, "r-1", "app-2", send);
        assert!(matches!(after, Shown::Unknown));
    }

    /// The door opens no file. It passes a reference on only when this
    /// launch may read that object.
    #[tokio::test]
    async fn an_attachment_needs_this_launchs_own_read_right() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        home.allow("app-1", "localhost://WebSpaces/Photos/*", "read");
        home.allow("app-1", "localhost://WebSpaces/Notes/a.md", "write");
        let own = "localhost://WebSpaces/Photos/a.png";
        for (other, expected) in [
            ("localhost://WebSpaces/Notes/a.md", "denied"),
            ("localhost://WebSpaces/Photos/../Notes/a.md", "rejected"),
            ("localhost://Users/self/a", "rejected"),
        ] {
            let answer = home.child.ask("app-1", message(&[own, other])).await;
            assert_eq!(code(&answer.unwrap()), expected, "{other}");
        }
        assert_eq!(home.asked(), 0);
        let answer = home.child.ask("app-1", message(&[own])).await.unwrap();
        assert_eq!(answer["status"], "ok");
    }

    #[tokio::test]
    async fn each_launch_has_its_own_limits() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        for launch in ["app-1", "app-2"] {
            home.allow(launch, SEND_RESOURCE, "message");
        }
        for _ in 0..SENDS_PER_MINUTE {
            assert_eq!(home.send("app-1").await["status"], "ok");
        }
        assert_eq!(code(&home.send("app-1").await), "busy");
        for _ in SENDS_PER_MINUTE..PERSONS_SENDS_PER_MINUTE {
            assert_eq!(home.send("app-2").await["status"], "ok");
        }
        record_launch(home.dir(), "app-3", &home.cid, &home.owner);
        home.allow("app-3", SEND_RESOURCE, "message");
        assert_eq!(code(&home.send("app-3").await), "busy");
    }

    /// A call over the size limit is not sent, and the door stays open.
    #[tokio::test]
    async fn a_call_has_a_size_limit() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        let body = "x".repeat(MAX_FRAME_BYTES);
        let large = json!({"message_id": "m-2", "to": "p", "body": body, "attachments": []});
        let large = HomeCall::Message(AppCall::Send(serde_json::from_value(large).unwrap()));
        assert!(home.child.ask("app-1", large).await.is_none());
        assert_eq!(home.send("app-1").await["status"], "ok");
    }

    /// Starts a wait and returns once Home really waits.
    async fn wait_in(home: &Fixture) -> tokio::task::JoinHandle<Option<Value>> {
        let before = home.asked();
        let child = home.child.clone();
        let wait = tokio::spawn(async move { child.ask("app-1", next_event()).await });
        while home.asked() == before {
            assert!(!wait.is_finished(), "the wait was refused");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        wait
    }

    async fn ended(wait: tokio::task::JoinHandle<Option<Value>>) -> Option<Value> {
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .expect("the wait ends at once")
            .unwrap()
    }

    /// Only one wait at a time. A cancelled one gives its place back.
    #[tokio::test]
    async fn a_cancelled_wait_makes_room_for_the_next() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let wait = wait_in(&home).await;
        // Another call of the same app does not give the place away.
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
        let second = home.child.ask("app-1", next_event()).await.unwrap();
        assert_eq!(code(&second), "busy");
        wait.abort();
        let _ = wait.await;
        wait_in(&home).await.abort();
    }

    /// The app may ask again as soon as it has an event, and it says which one
    /// it had. Home takes the last one back only when the launch ends.
    #[tokio::test]
    async fn an_event_stays_with_its_launch_until_that_ends() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        for loan in 0..50 {
            home.arrives();
            let call = json!({"message": {"next_event": {"finished": loan}}});
            let call = serde_json::from_value(call).unwrap();
            let event = home.child.ask("app-1", call).await.unwrap();
            assert_eq!(event["data"]["message_id"], "m-7");
            let asked = home.messages.calls.lock().unwrap().pop().unwrap();
            assert_eq!(asked["body"]["finished"], loan);
            assert_eq!(asked["app"], home.cid);
            assert_eq!(asked["launch"], "app-1");
        }
        assert!(home.is_reader("app-1"));
        // Calls fill the way to Home and nothing is read. The end still gets
        // there, and then nobody is shown what the launch asked for.
        for _ in 0..2 * MAX_OPEN_CALLS {
            let cancel = FromApps::Cancel { id: u64::MAX };
            home.child.say(&cancel);
        }
        home.child.say_surely(&FromApps::Ended {
            launch: "app-1".to_string(),
        });
        for _ in 0..1000 {
            if !home.is_reader("app-1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!home.is_reader("app-1"));
        let shown = home.show(
            "person:b",
            "r-9",
            "app-1",
            ("localhost://Users/self/a", "read"),
        );
        assert!(matches!(shown, Shown::Hidden));
    }

    /// One app that waits is enough for Home to see that the session of
    /// another one, which never asks again, has ended.
    #[tokio::test]
    async fn an_ended_session_holds_no_event() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        assert!(home.is_reader("app-1"));
        let _ = home.child.ask("app-2", next_event()).await.unwrap();
        assert!(!home.is_reader("app-1"));
    }

    /// Two sign-ins of one person opened Home's own app. Home works for it
    /// under one that has not ended.
    #[tokio::test]
    async fn a_call_is_answered_under_a_sign_in_that_still_stands() {
        let home = Fixture::new().await;
        let phone = home.signs_in_on_a_phone();
        for window in [&home.owner, &phone] {
            record_own_launch(home.dir(), "sharing-1", SHARING_APP, window);
        }
        let asks = || {
            let call = sharing("list", json!({}));
            admit(home.dir(), 1, "sharing-1", &call, &AtomicBool::new(false))
        };
        for (ends, left) in [(&home.owner, Some(&phone)), (&phone, None)] {
            let now = crate::auth::now_ts();
            crate::auth::revoke_session_grant(home.dir(), ends.session_id(), now).unwrap();
            let under = asks().ok().map(|admitted| admitted.context);
            assert!(under.as_ref() == left, "{}", ends.session_id());
        }
    }

    /// Two windows of one person opened the running app. It keeps what they
    /// allowed until the last of the two sign-ins ends. Anyone else who gets
    /// its id starts with nothing.
    #[tokio::test]
    async fn an_app_opened_in_another_window_keeps_what_its_person_allowed() {
        let home = Fixture::new().await;
        let (laptop, phone) = (home.owner.session_id(), home.signs_in_on_a_phone());
        home.allow("app-1", SEND_RESOURCE, "message");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let wait = wait_in(&home).await;
        for window in [&phone, &home.owner, &phone] {
            record_launch(home.dir(), "app-1", &home.cid, window);
        }
        assert_eq!(home.send("app-1").await["status"], "ok");
        home.arrives();
        assert_eq!(ended(wait).await.unwrap()["status"], "ok");
        for (session, stays) in [(laptop, true), ("auth:phone", false)] {
            let now = crate::auth::now_ts();
            crate::auth::revoke_session_grant(home.dir(), session, now).unwrap();
            retire_ended(home.dir());
            assert_eq!(home.is_reader("app-1"), stays, "{session}");
            assert_eq!(home.send("app-1").await["status"] == "ok", stays);
        }

        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let other = HomeLaunchTokenContext::for_test(
            "person:local:other",
            "auth:other",
            None,
            "grant:other",
            crate::auth::PrincipalKind::Human,
        );
        record_launch(home.dir(), "app-1", &home.cid, &other);
        assert!(!home.is_reader("app-1"));
    }

    /// The process that runs apps is gone, and with it every launch.
    #[tokio::test]
    async fn a_child_that_is_gone_holds_no_event() {
        let home = Fixture::new().await;
        let stream = childs_stream(home.dir(), 2);
        assert!(!home.is_reader("app-1"));
        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        assert!(home.is_reader("app-1"));
        drop(stream);
        for _ in 0..1000 {
            if !home.is_reader("app-1") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the launch is still open");
    }

    /// Home took the call and is then gone or silent: the message may have
    /// arrived, and the app gets its ID. A call that Home never got is none.
    #[tokio::test]
    async fn a_door_that_breaks_during_a_send_names_the_message() {
        let home = Fixture::new().await;
        let (ours, theirs) = StdStream::pair().unwrap();
        let child = Arc::new(Entrance::new(ours).unwrap());
        theirs.set_nonblocking(true).unwrap();
        let (mut taken, kept) = UnixStream::from_std(theirs).unwrap().into_split();
        let asking = child.clone();
        let send = tokio::spawn(async move { asking.ask("app-1", message(&[])).await });
        let _: FromApps = read_frame(&mut taken).await.unwrap();
        drop((taken, kept));
        let answer = ended(send).await.unwrap();
        assert_eq!(answer, app_inbox::may_have_arrived("m-1"));
        assert!(child.ask("app-1", message(&[])).await.is_none());
        assert_eq!(home.asked(), 0);
    }

    /// Apps together have a limit, and reaching it does not shut the door.
    #[tokio::test]
    async fn too_many_calls_at_once_are_refused() {
        let home = Fixture::new().await;
        for id in 0..MAX_CALLS_OF_APPS as u64 {
            let (answer, _) = oneshot::channel();
            let id = u64::MAX - id;
            lock(&home.child.calls).as_mut().unwrap().insert(id, answer);
        }
        assert_eq!(code(&home.send("app-1").await), "busy");
        lock(&home.child.calls).as_mut().unwrap().clear();
        assert_eq!(code(&home.send("app-1").await), "denied");
    }

    /// A session that ended without a word to the door: the event that then
    /// arrives does not reach the app and stays for the next one.
    #[tokio::test]
    async fn an_event_after_the_session_ended_does_not_reach_the_app() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let wait = wait_in(&home).await;
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        home.arrives();
        assert_eq!(code(&ended(wait).await.unwrap()), "stopped");
        assert!(!home.is_reader("app-1"));
    }

    /// Sign-out, a Home lock and the end of the app each end a wait and the
    /// right to send. Opening the app again starts with nothing allowed.
    #[tokio::test]
    async fn every_way_to_end_a_launch_shuts_the_door() {
        let home = Fixture::new().await;
        let allow = || {
            record_launch(home.dir(), "app-1", &home.cid, &home.owner);
            home.allow("app-1", SEND_RESOURCE, "message");
            home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        };
        let ends: [(&str, &dyn Fn()); 4] = [
            ("app ended", &|| {
                let launch = "app-1".to_string();
                home.child.say(&FromApps::Ended { launch }).unwrap();
            }),
            ("Home locked", &|| retire_all(home.dir())),
            ("publisher refused", &|| {
                approve(home.dir(), false);
                retire_ended(home.dir());
            }),
            ("signed out", &|| {
                let now = crate::auth::now_ts();
                crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now)
                    .unwrap();
                retire_ended(home.dir());
            }),
        ];
        for (what, end) in ends {
            allow();
            let wait = wait_in(&home).await;
            end();
            assert_eq!(code(&ended(wait).await.unwrap()), "stopped", "{what}");
            assert_eq!(code(&home.send("app-1").await), "denied", "{what}");
            approve(home.dir(), true);
            record_launch(home.dir(), "app-1", &home.cid, &home.owner);
            assert_eq!(code(&home.send("app-1").await), "denied", "{what}");
        }
    }

    /// A publisher the person no longer approves, and a withdrawn bundle.
    #[tokio::test]
    async fn an_app_that_home_no_longer_accepts_has_no_door() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
        approve(home.dir(), false);
        assert_eq!(code(&home.send("app-1").await), "denied");
        approve(home.dir(), true);
        assert_eq!(code(&home.send("app-1").await), "denied");

        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
        let publisher = crate::bundle_admission::tests::key(139);
        let notice = crate::bundle_start_tests::withdrawal(&publisher, &home.cid);
        crate::bundle_revocation::record_revocations(home.dir(), &[notice]).unwrap();
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert_eq!(home.asked(), 2);
    }

    fn people(params: Value) -> HomeCall {
        HomeCall::People(PeopleCall::read("summary", params).unwrap())
    }

    /// Contacts are for the app that Home opened as its own People app, and for
    /// the person who opened it. No approval gives them to another app.
    #[tokio::test]
    async fn only_homes_own_people_app_may_ask_about_people() {
        let home = Fixture::new().await;
        answer_people(&test_state(home.dir()));
        record_own_launch(home.dir(), "own-1", "people", &home.owner);
        record_own_launch(home.dir(), "own-2", "documents", &home.owner);
        let ask = |launch: &'static str| home.child.ask(launch, people(json!({})));
        let answer = ask("own-1").await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        assert!(answer["data"]["contacts"]["rows"].is_array(), "{answer}");
        assert_eq!(answer["data"]["in_community"], false, "{answer}");
        for resource in ["localhost://people/app/*", "elastos://*"] {
            for action in ["read", "write"] {
                home.allow("app-1", resource, action);
            }
        }
        for launch in ["app-1", "own-2", "never-opened", ""] {
            assert_eq!(code(&ask(launch).await.unwrap()), "denied", "{launch}");
        }
        // Its record gives no right to messages.
        assert_eq!(code(&home.send("own-1").await), "denied");
        assert_eq!(home.asked(), 0);
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        assert_eq!(code(&ask("own-1").await.unwrap()), "denied", "signed out");
        record_own_launch(home.dir(), "own-3", "people", &home.owner);
        retire_all(home.dir());
        assert_eq!(code(&ask("own-3").await.unwrap()), "denied", "locked");
    }

    /// Somebody who only visits this Home may look at People. Home gives their
    /// app no right to change it.
    #[cfg(not(elastos_unsupported_os_check))]
    #[test]
    fn a_visitors_people_app_gets_only_the_right_to_look() {
        use crate::enclave::bridge::{current, tests::with_guest};
        use crate::resource_bridge::{
            handle_component_resource_request, tests::plan_wait_bridge_for_test, ActivationStopFlag,
        };
        let resource = crate::provider_resource::PEOPLE_APP_PATTERN;
        let ask = async |home: &Fixture, action: &str, visits: bool| {
            let person = home.owner.principal_id();
            let mut ctx = plan_wait_bridge_for_test(home.dir(), person, "own-1", "own-1");
            ctx.manifest_capabilities
                .push(elastos_common::AuthorityBound {
                    resource: resource.into(),
                    actions: None,
                });
            ctx.stop = Some(Arc::new(ActivationStopFlag {
                guest: current().filter(|_| visits),
                ..Default::default()
            }));
            let request =
                json!({"type": "request_capability", "resource": resource, "action": action});
            let line = json!({"id": 1, "request": request}).to_string();
            let reply = handle_component_resource_request(&line, ctx).await.unwrap();
            code(&reply["response"]).to_string()
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        with_guest(|_| {
            rt.block_on(async {
                let home = Fixture::new().await;
                answer_people(&test_state(home.dir()));
                record_own_launch(home.dir(), "own-1", "people", &home.owner);
                for action in ["read", "write"] {
                    assert_eq!(ask(&home, action, false).await, "none", "{action}");
                }
                assert_eq!(ask(&home, "read", true).await, "none");
                assert_eq!(ask(&home, "write", true).await, "denied");
            });
            Ok(())
        })
        .unwrap();
    }

    /// The app runs before its launch is answered, so its first call can come
    /// before Home knows who opened it.
    #[tokio::test]
    async fn an_own_app_that_asks_early_waits_for_its_record() {
        let home = Fixture::new().await;
        answer_people(&test_state(home.dir()));
        let opening = launching(home.dir());
        let child = home.child.clone();
        let asked = tokio::spawn(async move { child.ask("own-1", people(json!({}))).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!asked.is_finished());
        record_own_launch(home.dir(), "own-1", "people", &home.owner);
        drop(opening);
        assert_eq!(asked.await.unwrap().unwrap()["status"], "ok");
        // Nobody opens an app now, so an unknown one is refused at once.
        let since = Instant::now();
        let refused = home.child.ask("own-9", people(json!({}))).await.unwrap();
        assert_eq!(code(&refused), "denied");
        assert!(since.elapsed() < RECORD_TIMEOUT / 2);
    }

    /// This door is the only caller of the People answers, so a build without
    /// the door has none of them.
    #[test]
    fn the_people_answers_are_built_only_with_this_door() {
        let answers = "\n#[cfg(unix)]\n#[path = \"gateway_people_app.rs\"]\n";
        assert!(include_str!("gateway.rs").contains(answers));
        assert!(include_str!("mod.rs").contains("\n#[cfg(unix)]\npub mod home_door;\n"));
    }

    /// Home's page reads the screen of the shown app, for its own person.
    #[tokio::test]
    async fn a_look_counts_for_the_persons_own_app_only() {
        let home = Fixture::new().await;
        record_own_launch(home.dir(), "own-1", "people", &home.owner);
        let looked = |launch: &str| {
            with_home(home.dir(), |home| home.launches[launch].looked.is_some()).unwrap()
        };
        looked_at(home.dir(), "person:b", "people");
        looked_at(home.dir(), home.owner.principal_id(), "documents");
        looked_at(home.dir(), "person:b", "own-1");
        looked_at(home.dir(), home.owner.principal_id(), "app-1");
        assert!(!looked("own-1"));
        looked_at(home.dir(), home.owner.principal_id(), "people");
        assert!(looked("own-1") && !looked("app-1"));
        // Home's page names the opening that it shows.
        record_own_launch(home.dir(), "own-2", "people", &home.owner);
        looked_at(home.dir(), home.owner.principal_id(), "own-2");
        assert!(looked("own-2") && !looked("app-1"));
    }

    /// An earlier child keeps its end of the old pair and gets nothing for
    /// it. A frame that is not on the list ends the door.
    #[tokio::test]
    async fn a_leftover_child_and_a_broken_one_are_shut_out() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        let second = child(home.dir(), 2);
        let forgotten = second.ask("app-1", message(&[])).await.unwrap();
        assert_eq!(code(&forgotten), "denied");
        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        home.allow("app-1", SEND_RESOURCE, "message");
        let answer = second.ask("app-1", message(&[])).await.unwrap();
        assert_eq!(answer["status"], "ok");
        let leftover = home.child.ask("app-1", message(&[])).await;
        let shut_out = |answer: &Option<Value>| match answer {
            None => true,
            Some(answer) => *answer == app_inbox::may_have_arrived("m-1"),
        };
        assert!(shut_out(&leftover), "{leftover:?}");
        for bad in [
            json!({"call": {"id": 9, "launch": "app-1", "call": {"message": {"next_event": {}}},
                "principal_id": "person:b"}}),
            json!({"call": {"id": 9, "launch": "app-1", "call": {"provider": {"op": "x"}}}}),
        ] {
            let third = child(home.dir(), 3);
            third.frames.send(frame(&bad).unwrap()).await.unwrap();
            let answer = third.ask("app-1", message(&[])).await;
            assert!(shut_out(&answer), "{bad}: {answer:?}");
        }
        assert_eq!(home.asked(), 1);
    }
}
