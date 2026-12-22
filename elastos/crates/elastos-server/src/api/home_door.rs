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
//! The caller names a launch. The person, their sign-in session and the app
//! come from the record the first process kept when it opened that app, and
//! so does what the person allowed it. The record ends with the session, a
//! Home lock, the app and either process.
//!
//! The first process trusts the second one to say which running app calls.

use std::collections::{BTreeMap, VecDeque};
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

use super::gateway::HomeLaunchTokenContext;
use crate::collaboration_direct_messages::app_inbox::{self, AppCall};

/// 32 KiB of message body can take six bytes a character in JSON.
const MAX_FRAME_BYTES: usize = 256 * 1024;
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
const MESSAGING: &str = "elastos://messaging/";
const SEND_RESOURCE: &str = "elastos://messaging/inbox/send";
const NEXT_EVENT_RESOURCE: &str = "elastos://messaging/inbox/next_event";

/// Everything an app can have asked of Home.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum HomeCall {
    Message(AppCall),
}

impl HomeCall {
    /// The resource and action the person must have allowed this launch.
    fn right(&self) -> (&'static str, &'static str) {
        match self {
            HomeCall::Message(AppCall::Send(_)) => (SEND_RESOURCE, "message"),
            HomeCall::Message(AppCall::NextEvent(_)) => (NEXT_EVENT_RESOURCE, "message"),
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
        }
        Ok(())
    }

    async fn answer(
        &self,
        admitted: &Admitted,
        launch: &str,
        since: Instant,
        over: impl Fn() -> bool,
    ) -> Value {
        match self {
            HomeCall::Message(call) => {
                let asker = app_inbox::Asker {
                    person: Some(&admitted.principal_id),
                    app: &admitted.app,
                    launch,
                    since,
                };
                app_inbox::ask(&admitted.registry, &asker, call, over).await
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
        }
    }

    fn timeout(&self) -> Duration {
        match self {
            HomeCall::Message(AppCall::Send(_)) => SEND_TIMEOUT,
            HomeCall::Message(AppCall::NextEvent(_)) => NEXT_EVENT_TIMEOUT,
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

struct Launch {
    context: HomeLaunchTokenContext,
    cid: LabCid,
    app_name: String,
    /// What the person allowed this launch: the requests they approved.
    allowed: Vec<Card>,
    sends: VecDeque<Instant>,
    /// The call that waits for this launch's next event.
    waiting: Option<u64>,
    /// Raised when the record is retired or the right to read messages is
    /// taken back. Open calls end on it.
    retired: Arc<AtomicBool>,
}

/// A request as the person saw it. A later answer uses this, not a new list.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::api) struct Card {
    /// The child's number for the request, and later for the grant.
    pub id: String,
    launch: String,
    pub resource: String,
    pub action: String,
    /// The person took it back, and the apps' Runtime has not confirmed that
    /// yet. It allows nothing here, and System goes on showing it.
    pub leaving: bool,
}

impl Card {
    fn is_same_right(&self, other: &Card) -> bool {
        self.resource == other.resource && self.action == other.action
    }

    fn gives(&self, resource: &str, action: &str) -> bool {
        !self.leaving && self.resource == resource && self.action == action
    }
}

struct Home {
    registry: Arc<ProviderRegistry>,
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
    /// Launches whose record ended. The app may still run for a moment, and
    /// nobody is shown what it asks for.
    closed: VecDeque<String>,
}

impl Home {
    /// Ends every record and the connection to the child of this start.
    fn shut(&mut self) {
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
        child: None,
        start: 0,
        serving: None,
        launches: BTreeMap::new(),
        launching: 0,
        ended_early: Vec::new(),
        sends: BTreeMap::new(),
        cards: BTreeMap::new(),
        closed: VecDeque::new(),
    };
    homes().insert(key.clone(), home);
    HostedHome(key)
}

pub(crate) struct HostedHome(PathBuf);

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
    let key = home_key(data_dir);
    if !homes().contains_key(&key) {
        return Ok(None);
    }
    let (ours, theirs) = StdStream::pair()?;
    ours.set_nonblocking(true)?;
    Ok(Some(Opening {
        home: key,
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
                    answer_call(&data_dir, &launch, call, cancelled, (id, frames)).await;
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
struct Launching(PathBuf);

/// The one way Home opens an app by its bundle: `send` asks the child, and
/// the launch it answers with is on record before anyone else hears of it.
pub(in crate::api) async fn open_app<T>(
    data_dir: &Path,
    cid: &str,
    context: &HomeLaunchTokenContext,
    send: impl std::future::Future<Output = anyhow::Result<(T, Option<String>)>>,
) -> anyhow::Result<T> {
    let _launching = launching(data_dir);
    let (answer, launch) = send.await?;
    if let Some(launch) = launch {
        record_launch(data_dir, &launch, cid, context);
    }
    Ok(answer)
}

fn launching(data_dir: &Path) -> Launching {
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

/// Remembers who opened an app: the person Home checked, and the id the child
/// answered.
fn record_launch(data_dir: &Path, launch: &str, cid: &str, context: &HomeLaunchTokenContext) {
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
    with_home(data_dir, |home| {
        // Opening a running app again answers its old id. The same person
        // keeps what they allowed; anyone else starts with nothing.
        if let Some(running) = home.launches.get_mut(launch) {
            if running.context == *context && running.cid == cid {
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
                cid,
                app_name,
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
    /// Not to be shown or answered: another person opened this app, or the
    /// request is not one that can be answered as it stands.
    Hidden,
    /// The app's name from the record, for the person who opened it.
    Theirs(String),
}

/// One request as the child lists it now.
pub(in crate::api) struct Request<'a> {
    pub id: &'a str,
    pub launch: &'a str,
    pub resource: &'a str,
    pub action: &'a str,
}

/// Forgets cards whose request is no longer open.
pub(in crate::api) fn keep_cards(data_dir: &Path, open: &[&str]) {
    with_home(data_dir, |home| {
        home.cards.retain(|id, _| open.contains(&id.as_str()))
    });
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
    if record.context.principal_id() != principal_id {
        return Shown::Hidden;
    }
    // One card is one operation: a pattern over messages is not shown.
    let names_one = [SEND_RESOURCE, NEXT_EVENT_RESOURCE].contains(&request.resource);
    if request.resource.starts_with(MESSAGING) && !(names_one && request.action == "message") {
        return Shown::Hidden;
    }
    let card = Card {
        id: request.id.to_string(),
        launch: request.launch.to_string(),
        resource: request.resource.to_string(),
        action: request.action.to_string(),
        leaving: false,
    };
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

/// The same request, taken for this person's answer to it: shown and taken in
/// one step, so another look at Inbox cannot come between. `Err` when it is
/// not theirs to answer, `None` for an app that Home did not open.
pub(in crate::api) fn take_card(
    data_dir: &Path,
    principal_id: &str,
    request: &Request<'_>,
) -> Result<Option<Card>, ()> {
    let mut homes = homes();
    let Some(home) = homes.get_mut(&home_key(data_dir)) else {
        return Ok(None);
    };
    match show_in(home, principal_id, request) {
        Shown::Unknown => Ok(None),
        Shown::Hidden => Err(()),
        Shown::Theirs(_) => Ok(home.cards.remove(request.id)),
    }
}

/// The person approved this card. Its launch may do what the card named, and
/// nothing else. An approval that is given again stands once.
pub(in crate::api) fn allow(data_dir: &Path, card: &Card) {
    with_home(data_dir, |home| {
        if let Some(launch) = home.launches.get_mut(&card.launch) {
            launch.allowed.retain(|right| right.id != card.id);
            launch.allowed.push(card.clone());
        }
    });
}

/// Nobody knows whether this approval reached the app. It counts for nothing
/// here, and stays on record until the apps' Runtime says that it is gone.
pub(in crate::api) fn doubt(data_dir: &Path, card: &Card) {
    with_home(data_dir, |home| {
        if let Some(launch) = home.launches.get_mut(&card.launch) {
            let same = |right: &&mut Card| right.id == card.id;
            if let Some(right) = launch.allowed.iter_mut().find(same) {
                right.leaving = true;
            }
        }
    });
}

/// The apps' Runtime confirmed that these grants are gone.
pub(in crate::api) fn confirm_gone(data_dir: &Path, launch: &str, grants: &[String]) {
    with_home(data_dir, |home| {
        if let Some(launch) = home.launches.get_mut(launch) {
            launch.allowed.retain(|right| !grants.contains(&right.id));
        }
    });
}

impl Card {
    pub(in crate::api) fn launch(&self) -> &str {
        &self.launch
    }
}

/// One running app of a person and what they allowed it.
pub(in crate::api) struct AppRights {
    pub launch: String,
    pub app: String,
    pub allowed: Vec<Card>,
}

/// The running apps that this person opened, by name.
pub(in crate::api) fn rights_of(data_dir: &Path, principal_id: &str) -> Vec<AppRights> {
    let mut apps: Vec<_> = with_home(data_dir, |home| {
        let launches = home.launches.iter();
        launches
            .filter(|(_, launch)| launch.context.principal_id() == principal_id)
            .map(|(id, launch)| AppRights {
                launch: id.clone(),
                app: launch.app_name.clone(),
                allowed: each_once(&launch.allowed),
            })
            .collect()
    })
    .unwrap_or_default();
    apps.sort_by(|a, b| (&a.app, &a.launch).cmp(&(&b.app, &b.launch)));
    apps
}

/// The rights without repeats. An app can ask twice for the same thing.
fn each_once(allowed: &[Card]) -> Vec<Card> {
    let mut rights: Vec<Card> = Vec::new();
    for card in allowed {
        let shown = |right: &Card| right.is_same_right(card) && right.leaving == card.leaving;
        if !rights.iter().any(shown) {
            rights.push(card.clone());
        }
    }
    rights
}

/// The person takes one right back from an app they opened. It counts here at
/// once. Answers every grant that gave it, for the apps' Runtime to end, and
/// none when there is no such right of theirs. Asked again, it answers those
/// that are not confirmed yet. A wait for messages ends with the right to read
/// them, and what the app held is free for another app.
pub(in crate::api) fn withdraw(
    data_dir: &Path,
    principal_id: &str,
    launch_id: &str,
    right: &str,
) -> Vec<String> {
    with_home(data_dir, |home| {
        let launch = home.launches.get_mut(launch_id)?;
        if launch.context.principal_id() != principal_id {
            return None;
        }
        let right = launch.allowed.iter().find(|card| card.id == right)?.clone();
        let mut grants = Vec::new();
        for card in launch.allowed.iter_mut() {
            // A new approval of the same right stands for itself.
            if card.is_same_right(&right) && card.leaving == right.leaving {
                grants.push(card.id.clone());
                card.leaving = true;
            }
        }
        if right.resource == NEXT_EVENT_RESOURCE && !right.leaving {
            launch.retired.store(true, Ordering::Release);
            launch.retired = Arc::default();
        }
        Some(grants)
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
            .map(|(id, launch)| (id.clone(), launch.context.clone(), launch.cid))
            .collect()
    })
    .unwrap_or_default();
    // The files are read without holding the record.
    for (ended, context, cid) in open {
        if session_ends(data_dir, &context, &cid).is_none() {
            with_home(data_dir, |home| home.retire(|id, _| id == ended));
        }
    }
}

/// When this launch's session ends, or `None` when it has, or when Home would
/// not accept the app now.
fn session_ends(data_dir: &Path, context: &HomeLaunchTokenContext, cid: &LabCid) -> Option<u64> {
    super::gateway::home_session_expiry(data_dir, context)
        .filter(|_| crate::runtime::accepted_bundle_name(data_dir, cid).is_ok())
}

/// Home was locked, or its owner was replaced.
pub(crate) fn retire_all(data_dir: &Path) {
    with_home(data_dir, |home| home.retire(|_, _| true));
}

fn allows(launch: &Launch, resource: &str, action: &str) -> bool {
    launch.allowed.iter().any(|card| {
        let pattern = ResourceId::new(card.resource.as_str());
        !card.leaving && card.action == action && ResourceId::new(resource).matches(&pattern)
    })
}

fn is_allowed(launch: &Launch, (resource, action): (&str, &str)) -> bool {
    launch
        .allowed
        .iter()
        .any(|card| card.gives(resource, action))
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
    principal_id: String,
    app: String,
    retired: Arc<AtomicBool>,
    session_ends: u64,
}

/// What this launch may do now, by the record and by the files: when its
/// session ends. A launch that is over is retired.
fn standing(data_dir: &Path, id: &str, call: &HomeCall) -> Result<u64, Value> {
    let not_opened = || refused("denied", "this app was not opened from Home");
    let (context, cid, allowed) = with_home(data_dir, |home| {
        let launch = home.launches.get(id)?;
        let allowed = is_allowed(launch, call.right());
        Some((launch.context.clone(), launch.cid, allowed))
    })
    .flatten()
    .ok_or_else(not_opened)?;
    let Some(session_ends) = session_ends(data_dir, &context, &cid) else {
        with_home(data_dir, |home| home.retire(|launch, _| launch == id));
        return Err(not_opened());
    };
    match allowed {
        true => Ok(session_ends),
        false => Err(refused("denied", "the person did not allow this app that")),
    }
}

/// Whether this launch is open and may not make this call any more.
fn is_withdrawn(data_dir: &Path, launch: &str, call: &HomeCall) -> bool {
    with_home(data_dir, |home| {
        let launch = home.launches.get(launch);
        launch.is_some_and(|launch| !is_allowed(launch, call.right()))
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
    let session_ends = standing(data_dir, launch, call)?;
    with_home(data_dir, |home| {
        // A cancelled call takes no place. One that is cancelled after this
        // gives its place back in `end_wait`.
        if cancelled.load(Ordering::Acquire) {
            return Some(Err(refused("stopped", "this call has ended")));
        }
        let launch = home.launches.get_mut(launch)?;
        let person = launch.context.principal_id().to_string();
        let sends = home.sends.entry(person.clone()).or_default();
        Some(call.within_limits(id, launch, sends).map(|()| Admitted {
            registry: home.registry.clone(),
            principal_id: person,
            app: launch.cid.to_string(),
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

async fn answer_call(
    data_dir: &Path,
    launch: &str,
    call: HomeCall,
    cancelled: Arc<AtomicBool>,
    (id, frames): (u64, mpsc::Sender<Vec<u8>>),
) {
    // The checks below count too, so Home's limit ends before the child's.
    let since = Instant::now();
    let say = async |answer: Value| {
        if let Some(frame) = frame(&Answer { id, answer }) {
            let _ = frames.send(frame).await;
        }
    };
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
        Err(refusal) => return say(refusal).await,
    };
    let ended = || {
        admitted.retired.load(Ordering::Acquire) || crate::auth::now_ts() >= admitted.session_ends
    };
    let over = || cancelled.load(Ordering::Acquire) || ended();
    let mut answer = call.answer(&admitted, launch, since, over).await;
    if !matches!(*call, HomeCall::Message(AppCall::NextEvent(_))) {
        return say(answer).await;
    }
    if answer["status"] == "ok" {
        // The event came after a wait. The app gets it only if all that let
        // the call in is still true. If not, the launch is no reader any
        // more, and the event is the next one again.
        let still = tokio::task::spawn_blocking({
            let (data_dir, launch, call) =
                (data_dir.to_path_buf(), launch.to_string(), call.clone());
            move || standing(&data_dir, &launch, &call).is_ok()
        });
        if !still.await.unwrap_or(false) || ended() {
            answer = refused("stopped", "this app may no longer read messages");
        }
    }
    // The app is open, so it hears why its wait ended and can ask again.
    if answer["code"] == "stopped" && is_withdrawn(data_dir, launch, &call) {
        answer = refused("denied", "the person took this right back");
    }
    // Before the answer: the app may ask again as soon as it has it.
    end_wait(data_dir, id);
    say(answer).await;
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

/// Passes one call of a running app on to Home.
pub(crate) async fn ask_home(launch: &str, call: HomeCall, stopped: impl Fn() -> bool) -> Value {
    let unavailable = || refused("unavailable", "this is not available on this Home");
    let Some(Some(entrance)) = ENTRANCE.get() else {
        return unavailable();
    };
    let ended = async {
        while !stopped() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        answer = entrance.ask(launch, call) => answer.unwrap_or_else(unavailable),
        () = ended => refused("stopped", "this app is stopping"),
    }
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
    /// is open as `app-1`, and a door to a child.
    struct Fixture {
        root: tempfile::TempDir,
        owner: HomeLaunchTokenContext,
        cid: String,
        messages: Arc<Messages>,
        child: Arc<Entrance>,
        _home: HostedHome,
    }

    impl Fixture {
        async fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let owner = signed_in_owner(root.path());
            approve(root.path(), true);
            let stager = stager(root.path()).await;
            let cid = stage(&stager, root.path(), "chat", true).await;
            let messages = Arc::new(Messages::default());
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("collaboration-direct", messages.clone())
                .await
                .unwrap();
            let _home = host(root.path(), registry);
            let child = Arc::new(child(root.path(), 1));
            record_launch(root.path(), "app-1", &cid, &owner);
            Self {
                root,
                owner,
                cid,
                messages,
                child,
                _home,
            }
        }

        fn dir(&self) -> &Path {
            self.root.path()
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

        /// The card of this request, taken for the person's answer.
        fn take(&self, person: &str, id: &str, what: (&str, &str)) -> Result<Option<Card>, ()> {
            let (resource, action) = what;
            let request = Request {
                id,
                launch: "app-1",
                resource,
                action,
            };
            take_card(self.dir(), person, &request)
        }

        /// The owner sees the request of `launch` and approves it.
        fn allow(&self, launch: &str, resource: &str, action: &str) {
            let id = format!("{launch} {resource}");
            let person = self.owner.principal_id();
            for _look in 0..2 {
                let shown = self.show(person, &id, launch, (resource, action));
                assert!(matches!(shown, Shown::Theirs(name) if name == "chat"));
            }
            let request = Request {
                id: &id,
                launch,
                resource,
                action,
            };
            let card = take_card(self.dir(), person, &request).unwrap().unwrap();
            allow(self.dir(), &card);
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
        for (person, what) in [("person:b", send), ("person:b", next), (owner, send)] {
            assert!(home.take(person, "r-1", what).is_err());
        }
        let card = home.take(owner, "r-1", next).unwrap().unwrap();
        allow(home.dir(), &card);
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert!(!hidden(home.show(owner, "r-2", "app-1", send)));
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert_eq!(home.asked(), 0);
    }

    /// The next call is refused, an open wait ends, and only the person who
    /// opened the app can take a right back. Another approval is a new one.
    #[tokio::test]
    async fn a_person_takes_a_right_back_from_a_running_app() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        home.allow("app-1", SEND_RESOURCE, "message");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        // The app asked twice to send. It is one right, by two grants.
        let again = home.take(owner, "again", (SEND_RESOURCE, "message"));
        allow(home.dir(), &again.unwrap().unwrap());
        let rights = rights_of(home.dir(), owner);
        assert_eq!(rights.len(), 1);
        assert_eq!(rights[0].launch, "app-1");
        assert_eq!(rights[0].app, "chat");
        let [send, next] = &rights[0].allowed[..] else {
            panic!("two rights")
        };
        assert!(rights_of(home.dir(), "person:b").is_empty());
        for (person, launch, right) in [
            ("person:b", "app-1", send.id.as_str()),
            (owner, "app-2", send.id.as_str()),
            (owner, "app-1", "no such right"),
        ] {
            assert!(withdraw(home.dir(), person, launch, right).is_empty());
        }
        assert_eq!(home.send("app-1").await["status"], "ok");

        let gone = withdraw(home.dir(), owner, "app-1", &send.id);
        assert_eq!(gone, [send.id.as_str(), "again"]);
        assert_eq!(code(&home.send("app-1").await), "denied");
        // The apps' Runtime did not confirm. System shows it, and the person
        // can try again. An approval in between is a right of its own.
        let left = |unfinished: bool| {
            let rights = rights_of(home.dir(), owner).remove(0).allowed;
            let sends = rights.iter().filter(|r| r.resource == SEND_RESOURCE);
            sends.filter(|r| r.leaving == unfinished).count()
        };
        assert_eq!((left(true), left(false)), (1, 0));
        let new = home.take(owner, "new", (SEND_RESOURCE, "message"));
        allow(home.dir(), &new.unwrap().unwrap());
        assert_eq!((left(true), left(false)), (1, 1));
        assert_eq!(home.send("app-1").await["status"], "ok");
        assert_eq!(withdraw(home.dir(), owner, "app-1", &send.id), gone);
        confirm_gone(home.dir(), "app-1", &gone);
        assert_eq!((left(true), left(false)), (0, 1));
        assert!(withdraw(home.dir(), owner, "app-1", &send.id).is_empty());
        let new = withdraw(home.dir(), owner, "app-1", "new");
        assert_eq!(new, ["new"]);
        confirm_gone(home.dir(), "app-1", &new);
        assert_eq!(code(&home.send("app-1").await), "denied");
        let wait = wait_in(&home).await;
        assert_eq!(withdraw(home.dir(), owner, "app-1", &next.id).len(), 1);
        let why = ended(wait).await.unwrap();
        assert_eq!(why, refused("denied", "the person took this right back"));
        assert!(!home.is_reader("app-1"));
        let again = home.child.ask("app-1", next_event()).await.unwrap();
        assert_eq!(code(&again), "denied");

        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
    }

    /// Home opens an app only through the function that records it.
    #[tokio::test]
    async fn an_app_is_on_record_when_home_opened_it() {
        let home = Fixture::new().await;
        let dir = home.dir();
        let sent = async { Ok(("opened", Some("app-2".to_string()))) };
        let opened = open_app(dir, &home.cid, &home.owner, sent).await.unwrap();
        assert_eq!(opened, "opened");
        let refused = async { Ok(("refused", None)) };
        open_app(dir, &home.cid, &home.owner, refused)
            .await
            .unwrap();
        let failed = async { anyhow::bail!("the child is gone") };
        let failed: anyhow::Result<()> = open_app(dir, &home.cid, &home.owner, failed).await;
        assert!(failed.is_err());
        let open: Vec<_> = rights_of(dir, home.owner.principal_id())
            .into_iter()
            .map(|app| app.launch)
            .collect();
        assert_eq!(open, ["app-1", "app-2"]);
        assert_eq!(with_home(dir, |home| home.launching), Some(0));
    }

    /// The child closes a request before Home hears that it was approved. A
    /// look at Inbox in between forgets the card, and the approval holds. When
    /// nobody knows whether it got there, it allows nothing and stays in view.
    #[tokio::test]
    async fn another_look_at_inbox_does_not_undo_an_approval() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        home.show(owner, "r-1", "app-1", (SEND_RESOURCE, "message"));
        keep_cards(home.dir(), &[]);
        let card = home.take(owner, "r-1", (SEND_RESOURCE, "message"));
        let card = card.unwrap().unwrap();
        keep_cards(home.dir(), &[]);
        allow(home.dir(), &card);
        assert_eq!(home.send("app-1").await["status"], "ok");
        doubt(home.dir(), &card);
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert!(rights_of(home.dir(), owner)[0].allowed[0].leaving);
        // The request is still open, and the person approves it again. It is
        // one right, in force, and it can be taken back at once.
        allow(home.dir(), &card);
        let rights = rights_of(home.dir(), owner).remove(0).allowed;
        assert_eq!(rights.len(), 1);
        assert!(!rights[0].leaving);
        assert_eq!(home.send("app-1").await["status"], "ok");
        assert_eq!(withdraw(home.dir(), owner, "app-1", "r-1"), ["r-1"]);
        assert_eq!(code(&home.send("app-1").await), "denied");
        confirm_gone(home.dir(), card.launch(), &["r-1".to_string()]);
        assert!(rights_of(home.dir(), owner)[0].allowed.is_empty());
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
