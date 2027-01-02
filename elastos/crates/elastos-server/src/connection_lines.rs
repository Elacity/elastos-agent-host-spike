//! Two connections at once, as the two SIM cards of a phone. Off unless the
//! owner sets `elastos config set several_connections true` and restarts Home.
//!
//! Home starts with one connection, as always (`connection_module`). With the
//! switch on, the owner may open a second one beside it and say which of the
//! two carries messages: for everything, for one app, or for one person. If
//! the one that was meant does not reach the person, the other one takes the
//! message, unless the owner said "only this one". No app learns any of this.
//! A call that is no message, such as a shared file, uses the first one only.
//!
//! A message is given to the other connection only when nothing of it was sent,
//! or when the receiving Home is known to take the same message once however
//! often it comes ([`may_come_twice`]). So a message is not lost by a change
//! and not received twice. What Home shows of it: `docs/SEVERAL_CONNECTIONS.md`.
use crate::carrier::lines::{Beside, Way};
use crate::carrier::{CarrierNode, CarrierProviderInvoker};
use crate::connection_module as module;
use anyhow::{ensure, Context};
use elastos_runtime::provider::{
    ProviderCarrierInvoker, ProviderCarrierRoute, ProviderError, ProviderInvocation,
    ProviderRegistry,
};
use futures_lite::future::Boxed;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};
use tokio::time::Instant;

/// The one switch, in Home's `config.toml`.
pub const SWITCH: &str = "several_connections";
/// The name of the built-in connection beside the CIDs of modules.
pub(crate) const BUILT_IN: &str = "built-in";
/// Chat's own messages. Every other app gives its own name.
pub(crate) const CHAT: &str = "chat-room";

const SCHEMA: &str = "elastos.several-connections/v1";
const MAX_BYTES: u64 = 128 * 1024;
const MAX_APPS: usize = 64;
const MAX_PEOPLE: usize = 512;
/// A message without an answer for this long also goes the other way.
const SILENCE: Duration = Duration::from_secs(3);
/// How long the connection that did not reach a Home comes second for it.
const SECOND_FOR: Duration = Duration::from_secs(120);
const MAX_BLOCKED: usize = 512;
/// A connection the owner stops using first ends the calls it has begun.
const LAST_CALLS: Duration = Duration::from_secs(35);
/// As for the first module: a Home that ran this long is not one it ends.
const SETTLED: Duration = Duration::from_secs(600);
const MAX_USED: usize = 200;
const MAX_ADDRESSES: usize = 128;

/// Which connection goes first, and whether the other one may help.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rule {
    pub connection: String,
    #[serde(default)]
    pub only: bool,
}

/// What the owner chose. A rule for a person is stronger than one for an app,
/// and that is stronger than the one for everything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    schema: String,
    pub second: Option<String>,
    /// Starts of the second module that have not ended in order yet.
    #[serde(default)]
    pub unfinished_starts: u8,
    #[serde(default)]
    pub everything: Option<Rule>,
    #[serde(default)]
    pub apps: BTreeMap<String, Rule>,
    /// By [`person_key`], so the file names nobody.
    #[serde(default)]
    pub people: BTreeMap<String, Rule>,
}

pub(crate) enum Place {
    Everything,
    App(String),
    Person(String),
}

/// `from` is the owner of the choice: two people of one Home choose apart.
pub(crate) fn person_key(from: &str, to: &str) -> String {
    let words = format!("elastos.several-connections.person/v1\n{from}\n{to}");
    hex::encode(Sha256::digest(words))
}

/// Whether the owner turned the switch on. A helper Runtime of a Home, which
/// has a data folder of its own, opens nothing.
pub fn is_on(data: &Path) -> bool {
    let key = crate::auth_state_files::home_key;
    let own = key(&crate::runtime::shared_home_bundle_and_trust_dir(data)) == key(data);
    let config = crate::config_file::read(data).unwrap_or_default();
    own && config.get(SWITCH).and_then(toml::Value::as_bool) == Some(true)
}

fn settings_path(data: &Path) -> PathBuf {
    data.join("ElastOS/System/Auth/several-connections.json")
}

pub(crate) fn read_settings(data: &Path) -> anyhow::Result<Settings> {
    let path = settings_path(data);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        found => {
            let found = found?;
            ensure!(
                found.is_file() && found.len() <= MAX_BYTES,
                "the saved choice is not a small regular file"
            );
        }
    }
    let settings: Settings = serde_json::from_slice(&std::fs::read(&path)?)?;
    ensure!(
        settings.schema == SCHEMA,
        "the saved choice has another form"
    );
    Ok(settings)
}

pub(crate) fn write_settings(data: &Path, settings: &Settings) -> anyhow::Result<()> {
    let path = settings_path(data);
    let parent = path.parent().context("the choice has no folder")?;
    crate::auth_state_files::ensure_regular_auth_parent(data, parent)?;
    let settings = Settings {
        schema: SCHEMA.into(),
        ..settings.clone()
    };
    crate::auth_state_files::write_secret_json_atomic(&path, &settings)
}

impl Settings {
    fn rule_for(&self, about: &Sending) -> Option<&Rule> {
        let person = self.people.get(&person_key(&about.from, &about.to));
        person
            .or_else(|| self.apps.get(&about.app))
            .or(self.everything.as_ref())
    }

    /// These connections are gone, and every choice of them. A choice that
    /// stays behind would hold messages back.
    fn forget(&mut self, gone: impl Fn(&str) -> bool) -> bool {
        let before = self.clone();
        if self.second.as_deref().is_some_and(&gone) {
            self.second = None;
            self.unfinished_starts = 0;
        }
        self.everything = self.everything.take().filter(|r| !gone(&r.connection));
        self.apps.retain(|_, rule| !gone(&rule.connection));
        self.people.retain(|_, rule| !gone(&rule.connection));
        *self != before
    }
}

/// Who sends a message to whom. Home's own code says it around the call; it
/// goes to nobody else. A call without it follows no choice.
#[derive(Debug, Clone)]
pub(crate) struct Sending {
    pub app: String,
    pub from: String,
    pub to: String,
    /// Empty for a notice, which is not kept in the record.
    pub message_id: String,
}

tokio::task_local! {
    static SENDING: Sending;
}

/// Runs `call`, which sends this message to another Home.
pub(crate) async fn sending<T>(about: Sending, call: impl std::future::Future<Output = T>) -> T {
    SENDING.scope(about, call).await
}

/// Calls whose receiver takes the same one once, however often it comes: a
/// message by its ID or signed envelope, a notice about it, the end of a contact.
fn may_come_twice(call: &ProviderInvocation) -> bool {
    use crate::collaboration_direct_messages as direct;
    call.target == direct::DIRECT_MESSAGE_PROVIDER_SCHEME
        && matches!(
            call.op.as_str(),
            direct::DIRECT_MESSAGE_PROVIDER_OP
                | direct::DIRECT_REVOCATION_PROVIDER_OP
                | direct::app_inbox::APP_DELIVER_OP
                | direct::app_inbox::APP_READ_OP
                | direct::app_inbox::APP_SHOWN_OP
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    /// The other Home answered, or this one could not make the call at all.
    Answered,
    /// Nothing left this Home.
    NotSent,
    /// It was sent, and nobody knows whether it arrived.
    Unknown,
}

fn came(result: &Result<Value, ProviderError>) -> Came {
    use std::io::ErrorKind::ConnectionAborted;
    match result {
        Err(ProviderError::Unavailable(_)) => Came::NotSent,
        Err(ProviderError::Io(error)) if error.kind() == ConnectionAborted => Came::NotSent,
        Err(ProviderError::Io(_)) => Came::Unknown,
        Err(ProviderError::Provider(why)) => crate::carrier::route_cause(why)
            .filter(|cause| !crate::carrier::peer_answered_no(cause))
            .map_or(Came::Answered, |_| Came::Unknown),
        _ => Came::Answered,
    }
}

type Outcome = Result<Value, ProviderError>;
type End = Box<dyn FnOnce() -> Boxed<()> + Send>;

/// One open connection.
struct Line {
    id: String,
    calls: Arc<dyn ProviderCarrierInvoker>,
    busy: Arc<RwLock<()>>,
    end: Mutex<Option<End>>,
}

/// A connection that stays open while a call is on it.
struct Held {
    line: Arc<Line>,
    _busy: OwnedRwLockReadGuard<()>,
}

impl Line {
    fn new(id: String, calls: Arc<dyn ProviderCarrierInvoker>, end: Option<End>) -> Arc<Self> {
        Arc::new(Self {
            id,
            calls,
            busy: Arc::default(),
            end: Mutex::new(end),
        })
    }

    fn hold(self: &Arc<Self>) -> Option<Held> {
        let _busy = self.busy.clone().try_read_owned().ok()?;
        let line = self.clone();
        Some(Held { line, _busy })
    }

    /// Nobody can begin a call on it any more. Those it has go on for at most
    /// `patience`.
    async fn close(&self, patience: Duration) {
        let _ = tokio::time::timeout(patience, self.busy.write()).await;
        let end = self.end.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(end) = end {
            end().await;
        }
    }
}

impl Held {
    async fn call(
        &self,
        route: &ProviderCarrierRoute,
        invocation: &ProviderInvocation,
        request: Value,
    ) -> Outcome {
        self.line
            .calls
            .invoke_carrier_provider(route, invocation, request)
            .await
    }
}

pub(crate) struct Opened {
    pub calls: Arc<dyn ProviderCarrierInvoker>,
    pub end: End,
}

/// Opens a connection by its name. Tests have their own.
#[async_trait::async_trait]
pub(crate) trait Opener: Send + Sync {
    async fn open(&self, id: &str) -> anyhow::Result<Opened>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Became {
    Arrived,
    Refused,
    /// It may have arrived.
    Unknown,
    NotSent,
}

/// What became of one message, and by which connection.
#[derive(Debug, Clone)]
pub(crate) struct Used {
    pub at: u64,
    pub about: Sending,
    pub connection: Option<String>,
    /// The connection that was meant and did not reach the person.
    pub instead_of: Option<String>,
    pub became: Became,
}

struct State {
    second: Option<Arc<Line>>,
    /// None when the saved choice cannot be read. Then nothing is sent: the
    /// owner may have said "only this one".
    settings: Option<Settings>,
    problem: Option<String>,
    /// Connection and Home, until when it comes second there.
    blocked: BTreeMap<(String, String), Instant>,
    /// The last messages, oldest first. Only while Home runs.
    used: VecDeque<Used>,
    /// The last address of each Home, for a built-in connection opened later.
    addresses: VecDeque<(String, String)>,
    /// Connections that end their last calls. One of them can be the one the
    /// owner wants back, and a module may not be there twice.
    retiring: Option<tokio::task::JoinHandle<()>>,
    /// Home stops: nothing opens any more.
    closing: bool,
}

/// The connections of a running Home.
pub struct Lines {
    data: PathBuf,
    first: Arc<Line>,
    opener: Box<dyn Opener>,
    state: Mutex<State>,
    /// One change at a time.
    changing: tokio::sync::Mutex<()>,
}

static RUNNING: LazyLock<Mutex<BTreeMap<PathBuf, Arc<Lines>>>> = LazyLock::new(Mutex::default);

fn homes() -> MutexGuard<'static, BTreeMap<PathBuf, Arc<Lines>>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn running(data: &Path) -> Option<Arc<Lines>> {
    homes()
        .get(&crate::auth_state_files::home_key(data))
        .cloned()
}

#[derive(Debug)]
pub(crate) enum Refusal {
    SameConnection,
    NotConfirmed,
    NotThere,
    TooMany,
    /// The new connection did not open. The old choice stands.
    NotOpened(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SameConnection => f.write_str(say!("server.home_already_uses_this_connection")),
            Self::NotConfirmed => {
                f.write_str(say!("server.confirm_the_second_connection_with_your"))
            }
            Self::NotThere => {
                f.write_str(say!("server.this_connection_is_not_in_use_on_this_home"))
            }
            Self::TooMany => f.write_str(say!("server.there_are_too_many_choices_take_one_away")),
            Self::NotOpened(why) => write!(f, say!("server.why_nothing_was_changed"), why = why),
        }
    }
}
impl std::error::Error for Refusal {}

impl Lines {
    pub(crate) fn new(
        data: &Path,
        first: (String, Arc<dyn ProviderCarrierInvoker>),
        opener: Box<dyn Opener>,
    ) -> Arc<Self> {
        let settings = read_settings(data).inspect_err(|error| {
            tracing::warn!("the choice of connections cannot be read: {error:#}");
        });
        let problem = settings
            .is_err()
            .then(|| say!("server.the_saved_choice_of_connections_cannot_be").to_string());
        Arc::new(Self {
            data: data.to_path_buf(),
            first: Line::new(first.0, first.1, None),
            opener,
            state: Mutex::new(State {
                second: None,
                settings: settings.ok(),
                problem,
                blocked: BTreeMap::new(),
                used: VecDeque::new(),
                addresses: VecDeque::new(),
                retiring: None,
                closing: false,
            }),
            changing: tokio::sync::Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Saves a change first and uses it then.
    fn change<T>(&self, act: impl FnOnce(&mut Settings) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let mut state = self.state();
        let mut next = state.settings.clone().unwrap_or_default();
        let done = act(&mut next)?;
        next.schema = SCHEMA.into();
        write_settings(&self.data, &next)?;
        if state.settings.replace(next).is_none() {
            state.problem = None;
        }
        Ok(done)
    }

    /// System finds these connections by their Home.
    pub(crate) fn run(self: &Arc<Self>) {
        homes().insert(crate::auth_state_files::home_key(&self.data), self.clone());
    }

    /// The connection Home starts with can be another one than last time.
    /// Without a readable choice of it, nothing is known to be gone.
    fn keep_what_is_there(&self) {
        let (first, saved) = (self.first.id.as_str(), self.state().settings.clone());
        let tidy = |settings: &mut Settings| {
            let second = settings.second.take().filter(|id| id != first);
            settings.unfinished_starts *= u8::from(second.is_some());
            settings.second = second.clone();
            settings.forget(|id| id != first && Some(id) != second.as_deref());
        };
        let Some(before) = saved.filter(|_| !first.is_empty()) else {
            return;
        };
        let mut after = before.clone();
        tidy(&mut after);
        if after != before {
            let saved = self.change(|settings| {
                tidy(settings);
                Ok(())
            });
            if let Err(error) = saved {
                tracing::warn!("cannot save which connections are left: {error:#}");
            }
        }
    }

    /// Opens the connection the owner chose earlier, after a start of Home.
    pub(crate) async fn open_chosen(self: &Arc<Self>) {
        let _one = self.changing.lock().await;
        self.keep_what_is_there();
        let (chosen, unfinished) = match &self.state().settings {
            Some(settings) => (settings.second.clone(), settings.unfinished_starts),
            None => return,
        };
        let Some(id) = chosen else {
            return;
        };
        // With two modules nobody can tell which one ended Home. The second is
        // left out first, so that Home keeps the one it started with.
        let limit = if self.first.id == BUILT_IN { 2 } else { 1 };
        let opened = if unfinished >= limit {
            Err(anyhow::anyhow!(say!(
                "server.home_ended_unexpectedly_with_the_second"
            )))
        } else {
            self.open(&id, unfinished).await
        };
        if let Err(error) = opened {
            tracing::warn!("the second connection is not in use: {error:#}");
            self.state().problem = Some(error.to_string());
        }
    }

    async fn open(self: &Arc<Self>, id: &str, unfinished: u8) -> anyhow::Result<()> {
        if id != BUILT_IN {
            self.change(|settings| {
                settings.second = Some(id.to_string());
                settings.unfinished_starts = unfinished + 1;
                Ok(())
            })
            .context(say!("server.home_cannot_save_that_it_starts_this_module"))?;
        }
        let retiring = self.state().retiring.take();
        if let Some(retiring) = retiring {
            let _ = retiring.await;
        }
        let opened = match self.opener.open(id).await {
            Ok(opened) => opened,
            Err(error) => {
                self.settle(id);
                return Err(error);
            }
        };
        let line = Line::new(id.to_string(), opened.calls, Some(opened.end));
        let (closing, old, addresses) = {
            let mut state = self.state();
            state.problem = None;
            state.blocked.clear();
            let addresses = state.addresses.clone();
            match state.closing {
                true => (true, Some(line.clone()), addresses),
                false => (false, state.second.replace(line.clone()), addresses),
            }
        };
        if closing {
            line.close(Duration::ZERO).await;
            self.settle(id);
            anyhow::bail!(say!("server.home_stops"));
        }
        self.retire(old);
        if id == BUILT_IN {
            for (peer, address) in addresses {
                let _ = line.calls.remember_peer_ticket(&peer, &address).await;
            }
            return Ok(());
        }
        // Taken away while it opened: whoever did it found nothing to stop.
        if withdrawn(&self.data, id).unwrap_or(true) {
            self.stop(|open| open == id).await;
            anyhow::bail!(say!("server.the_module_was_withdrawn_so_home_stopped_it"));
        }
        let (lines, id) = (Arc::downgrade(self), id.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(SETTLED).await;
            if let Some(lines) = Weak::upgrade(&lines) {
                lines.settle(&id);
            }
        });
        Ok(())
    }

    /// No new call takes this connection. It closes when the last one ended.
    fn retire(&self, old: Option<Arc<Line>>) {
        let Some(old) = old else {
            return;
        };
        let mut state = self.state();
        let before = state.retiring.take();
        state.retiring = Some(tokio::spawn(async move {
            old.close(LAST_CALLS).await;
            if let Some(before) = before {
                let _ = before.await;
            }
        }));
    }

    /// This connection did not end Home.
    fn settle(&self, id: &str) {
        let counted = |settings: &Settings| {
            settings.second.as_deref() == Some(id) && settings.unfinished_starts > 0
        };
        if self.state().settings.as_ref().is_some_and(counted) {
            let saved = self.change(|settings| {
                settings.unfinished_starts = 0;
                Ok(())
            });
            if let Err(error) = saved {
                tracing::warn!("cannot save that the second connection ran in order: {error:#}");
            }
        }
    }

    /// The owner opens a second connection, changes it, or goes back to one.
    /// Messages go on over the first one meanwhile.
    pub(crate) async fn choose_second(
        self: &Arc<Self>,
        id: Option<&str>,
        confirmed: impl FnOnce() -> bool,
    ) -> anyhow::Result<()> {
        let _one = self.changing.lock().await;
        let Some(id) = id else {
            self.change(|settings| {
                // The one connection that is left carries everything again.
                settings.forget(|id| id != self.first.id);
                Ok(())
            })?;
            let old = {
                let mut state = self.state();
                state.problem = None;
                state.second.take()
            };
            self.retire(old);
            return Ok(());
        };
        ensure!(id != self.first.id, Refusal::SameConnection);
        if id != BUILT_IN {
            ensure!(module::SUPPORTED, module::ChoiceRefusal::Unsupported);
            let known = module::may_be_chosen(&self.data, id)?;
            ensure!(known, module::ChoiceRefusal::NotApproved);
        }
        ensure!(confirmed(), Refusal::NotConfirmed);
        let open = self.state().second.as_ref().is_some_and(|l| l.id == id);
        if open {
            return Ok(());
        }
        let before = self.state().settings.clone().unwrap_or_default();
        if let Err(error) = self.open(id, 0).await {
            tracing::warn!("the second connection did not open: {error:#}");
            let why = Refusal::NotOpened(error.to_string());
            self.change(|settings| {
                *settings = before;
                Ok(())
            })?;
            return Err(why.into());
        }
        self.change(|settings| {
            settings.second = Some(id.to_string());
            settings.forget(|known| known != self.first.id && known != id);
            Ok(())
        })
    }

    /// Which connection carries messages. It counts from the next message on.
    pub(crate) fn choose_rule(&self, place: Place, rule: Option<Rule>) -> anyhow::Result<()> {
        self.change(|settings| {
            if let Some(rule) = &rule {
                let named = Some(rule.connection.as_str());
                let there =
                    named == Some(self.first.id.as_str()) || named == settings.second.as_deref();
                ensure!(there, Refusal::NotThere);
            }
            let (rules, key, most) = match place {
                Place::Everything => {
                    settings.everything = rule;
                    return Ok(());
                }
                Place::App(app) => (&mut settings.apps, app, MAX_APPS),
                Place::Person(person) => (&mut settings.people, person, MAX_PEOPLE),
            };
            match rule {
                None => {
                    rules.remove(&key);
                }
                Some(rule) => {
                    ensure!(
                        rules.contains_key(&key) || rules.len() < most,
                        Refusal::TooMany
                    );
                    rules.insert(key, rule);
                }
            }
            Ok(())
        })?;
        self.state().blocked.clear();
        Ok(())
    }

    /// Stops the second connection at once when it is one of these.
    async fn stop(&self, gone: impl Fn(&str) -> bool) {
        let why = say!("server.the_module_was_withdrawn_so_home_stopped_it");
        self.stop_because(gone, why).await;
    }

    async fn stop_because(&self, gone: impl Fn(&str) -> bool, why: &str) {
        let old = {
            let mut state = self.state();
            let gone = state.second.as_ref().is_some_and(|line| gone(&line.id));
            gone.then(|| {
                state.problem = Some(why.into());
                state.second.take()
            })
            .flatten()
        };
        if let Some(old) = old {
            old.close(Duration::ZERO).await;
            self.settle(&old.id);
        }
    }

    /// Home stops in order.
    pub(crate) async fn finish(&self) {
        homes().remove(&crate::auth_state_files::home_key(&self.data));
        let second = {
            let mut state = self.state();
            state.closing = true;
            state.second.take()
        };
        if let Some(second) = second {
            second.close(Duration::ZERO).await;
            self.settle(&second.id);
        }
    }

    /// The connection for this message, and the one that may help.
    fn way(&self, about: &Sending, peer: &str) -> Result<(Held, Option<Held>), ProviderError> {
        let waits = |why: &str| ProviderError::Unavailable(why.to_string());
        let mut state = self.state();
        let Some(settings) = &state.settings else {
            return Err(waits("the choice of connections cannot be read"));
        };
        let rule = settings.rule_for(about).cloned();
        let first = self.first.hold();
        let second = state.second.as_ref().and_then(Line::hold);
        let is_named = |held: &Option<Held>| {
            let named = rule.as_ref().map(|rule| &rule.connection);
            held.as_ref().is_some_and(|h| Some(&h.line.id) == named)
        };
        let (one, other) = match (is_named(&second), is_named(&first)) {
            (true, _) => (second, first),
            (_, true) => (first, second),
            _ if rule.as_ref().is_some_and(|rule| rule.only) => {
                return Err(waits("the chosen connection is not in use"));
            }
            _ => (first, second),
        };
        if rule.is_some_and(|rule| rule.only) {
            let one = one.ok_or_else(|| waits("the chosen connection is not in use"))?;
            return Ok((one, None));
        }
        let (one, other) = match (one, other) {
            (Some(one), other) => (one, other),
            (None, Some(other)) => (other, None),
            (None, None) => return Err(waits("no connection is in use")),
        };
        let now = Instant::now();
        state.blocked.retain(|_, until| *until > now);
        let blocked = |held: &Held| {
            let at = (held.line.id.clone(), peer.to_string());
            state.blocked.contains_key(&at)
        };
        Ok(match other {
            Some(other) if blocked(&one) && !blocked(&other) => (other, Some(one)),
            other => (one, other),
        })
    }

    /// Notes which connection reached this Home, and which one did not.
    fn reached(&self, by: &str, not_by: Option<&str>, peer: &str) {
        let mut state = self.state();
        state.blocked.remove(&(by.to_string(), peer.to_string()));
        if let Some(not_by) = not_by {
            if state.blocked.len() >= MAX_BLOCKED {
                state.blocked.pop_first();
            }
            let until = Instant::now() + SECOND_FOR;
            let at = (not_by.to_string(), peer.to_string());
            state.blocked.insert(at, until);
        }
    }

    fn note(&self, about: Sending, result: &Outcome, by: Option<&str>, instead_of: Option<&str>) {
        if about.message_id.is_empty() {
            return;
        }
        let became = match (came(result), result) {
            (Came::Answered, Ok(answer)) if answer["status"] == "ok" => Became::Arrived,
            (Came::Answered, _) => Became::Refused,
            (Came::Unknown, _) => Became::Unknown,
            (Came::NotSent, _) => Became::NotSent,
        };
        let mut state = self.state();
        // A message that Home sends again has one place in the record.
        state.used.retain(|used| {
            used.about.message_id != about.message_id || used.about.from != about.from
        });
        if state.used.len() >= MAX_USED {
            state.used.pop_front();
        }
        state.used.push_back(Used {
            at: crate::auth::now_ts(),
            about,
            connection: by.filter(|_| became != Became::NotSent).map(str::to_owned),
            instead_of: instead_of.map(str::to_owned),
            became,
        });
    }

    /// The last messages of this person, newest first.
    pub(crate) fn used_by(&self, from: &str) -> Vec<Used> {
        let state = self.state();
        let own = state.used.iter().rev().filter(|u| u.about.from == from);
        own.cloned().collect()
    }

    pub(crate) fn now(&self) -> Now {
        let state = self.state();
        Now {
            first: self.first.id.clone(),
            second_in_use: state.second.as_ref().map(|line| line.id.clone()),
            problem: state.problem.clone(),
            settings: state.settings.clone().unwrap_or_default(),
        }
    }
}

/// What the owner sees in System.
pub(crate) struct Now {
    pub first: String,
    pub second_in_use: Option<String>,
    pub problem: Option<String>,
    pub settings: Settings,
}

#[async_trait::async_trait]
impl ProviderCarrierInvoker for Lines {
    async fn remember_peer_ticket(&self, peer: &str, address: &str) -> Result<(), ProviderError> {
        let second = {
            let mut state = self.state();
            state.addresses.retain(|(known, _)| known != peer);
            if state.addresses.len() >= MAX_ADDRESSES {
                state.addresses.pop_front();
            }
            let new = (peer.to_string(), address.to_string());
            state.addresses.push_back(new);
            // An address is for the built-in sockets. A module needs none.
            state.second.clone().filter(|line| line.id == BUILT_IN)
        };
        let first = self.first.calls.remember_peer_ticket(peer, address).await;
        match second {
            Some(line) => line
                .calls
                .remember_peer_ticket(peer, address)
                .await
                .or(first),
            None => first,
        }
    }

    async fn invoke_carrier_provider(
        &self,
        route: &ProviderCarrierRoute,
        invocation: &ProviderInvocation,
        request: Value,
    ) -> Outcome {
        let about = SENDING.try_with(Clone::clone).ok();
        let (ProviderCarrierRoute::PeerDid { peer_did, .. }, Some(about)) = (route, about) else {
            let first = &self.first.calls;
            return first
                .invoke_carrier_provider(route, invocation, request)
                .await;
        };
        let (one, other) = match self.way(&about, peer_did) {
            Ok(way) => way,
            Err(refusal) => {
                let result = Err(refusal);
                self.note(about, &result, None, None);
                return result;
            }
        };
        let Some(other) = other else {
            let result = one.call(route, invocation, request).await;
            self.note(about, &result, Some(&one.line.id), None);
            return result;
        };
        let (result, by_one) = either(&one, &other, route, invocation, request).await;
        let (by, not_by) = match by_one {
            true => (&one.line.id, None),
            false => (&other.line.id, Some(one.line.id.as_str())),
        };
        if came(&result) == Came::Answered {
            self.reached(by, not_by, peer_did);
        }
        self.note(about, &result, Some(by), not_by);
        result
    }
}

/// One call over the first of two connections, and over the other when that
/// one does not get through. Says whether the first one gave the result.
async fn either(
    one: &Held,
    other: &Held,
    route: &ProviderCarrierRoute,
    invocation: &ProviderInvocation,
    request: Value,
) -> (Outcome, bool) {
    let again = may_come_twice(invocation);
    let mut by_one = std::pin::pin!(one.call(route, invocation, request.clone()));
    let mut by_other = std::pin::pin!(other.call(route, invocation, request));
    let early = match again {
        true => tokio::time::timeout(SILENCE, &mut by_one).await.ok(),
        false => Some((&mut by_one).await),
    };
    let (result, other_result) = match early {
        Some(result) => match came(&result) {
            Came::Answered => return (result, true),
            Came::Unknown if !again => return (result, true),
            _ => (result, by_other.await),
        },
        // Silence. Both may answer now, and the first answer counts.
        None => tokio::select! {
            result = &mut by_one => match came(&result) {
                Came::Answered => return (result, true),
                _ => (result, by_other.await),
            },
            result = &mut by_other => match came(&result) {
                Came::Answered => return (result, false),
                _ => (by_one.await, result),
            },
        },
    };
    // Neither may hide that the message perhaps arrived by the other.
    match (came(&result), came(&other_result)) {
        (_, Came::Answered) => (other_result, false),
        (Came::Answered | Came::Unknown, _) => (result, true),
        (Came::NotSent, Came::Unknown) => (other_result, false),
        (Came::NotSent, Came::NotSent) => (result, true),
    }
}

/// Whether the owner took this module away or its publisher called it back.
fn withdrawn(data: &Path, cid: &str) -> anyhow::Result<bool> {
    if cid == module::OWN {
        return Ok(false);
    }
    let revoked = crate::bundle_revocation::load_revocations(data)?;
    let approved = crate::provider_install::carrier_library_grants(data)?;
    let Some((_, publisher)) = approved.into_iter().find(|(known, _)| known == cid) else {
        return Ok(true);
    };
    Ok(crate::bundle_admission::check_bundle_not_revoked(&revoked, cid, &publisher).is_err())
}

/// The owner removed these modules or withdrew their publisher.
pub(crate) async fn withdraw(data: &Path, cids: &[String]) {
    let gone = |id: &str| cids.iter().any(|cid| cid == id);
    let saved = match running(data) {
        Some(lines) => {
            lines.stop(gone).await;
            let named = lines.state().settings.clone();
            match named.is_some_and(|mut settings| settings.forget(gone)) {
                true => lines
                    .change(|settings| Ok(settings.forget(gone)))
                    .map(|_| ()),
                false => Ok(()),
            }
        }
        // The switch is off, or Home is not connected. A choice from before
        // must not come back with the switch.
        None => match read_settings(data) {
            Ok(mut settings) => match settings.forget(gone) {
                true => write_settings(data, &settings),
                false => Ok(()),
            },
            Err(_) => Ok(()),
        },
    };
    if let Err(error) = saved {
        tracing::warn!("cannot save that a connection was taken away: {error:#}");
    }
}

/// A publisher called a module back. It stops; the owner's choice stays, and
/// what only this module may carry waits.
pub(crate) async fn stop_if_revoked(data: &Path) {
    let Some(lines) = running(data) else {
        return;
    };
    let second = lines.now().second_in_use.filter(|id| id != BUILT_IN);
    if let Some(id) = second {
        if withdrawn(data, &id).unwrap_or(false) {
            lines.stop(|open| open == id).await;
        }
    }
}

/// The owner's wallet does not hold the pass of this module any more.
pub(crate) async fn stop_without_pass(data: &Path, cid: &str, why: &str) {
    if let Some(lines) = running(data) {
        lines.stop_because(|open| open == cid, why).await;
    }
}

struct HomeOpener {
    beside: Beside,
    data: PathBuf,
}

#[async_trait::async_trait]
impl Opener for HomeOpener {
    async fn open(&self, id: &str) -> anyhow::Result<Opened> {
        const BROKEN: &str = say!("server.the_second_connection_could_not_be_opened");
        if id == BUILT_IN {
            let second = self.beside.open(Way::BuiltIn).await.context(BROKEN)?;
            let calls = second.calls.clone();
            let end: End = Box::new(move || Box::pin(second.close()));
            return Ok(Opened { calls, end });
        }
        ensure!(module::SUPPORTED, module::UNSUPPORTED);
        let runtime = crate::api::gateway::app_admission_runtime(&self.data)
            .await
            .context(say!("server.home_cannot_check_the_module"));
        let admission = runtime.as_ref().map_err(|error| anyhow::anyhow!("{error}"));
        let prepared = module::prepare(admission, &self.data, id).await?;
        let own = self.beside.own_key();
        let loaded = tokio::task::spawn_blocking(move || prepared.load(own)).await?;
        let (link, running) = loaded?;
        module::runs_beside(&self.data, Some(running.clone()));
        let data = self.data.clone();
        let stop = async move {
            module::runs_beside(&data, None);
            let _ = tokio::task::spawn_blocking(move || running.stop()).await;
        };
        let second = match self.beside.open(Way::Module(link)).await {
            Ok(second) => second,
            Err(error) => {
                stop.await;
                return Err(error.context(BROKEN));
            }
        };
        let calls = second.calls.clone();
        let end: End = Box::new(move || {
            Box::pin(async move {
                second.close().await;
                stop.await;
            })
        });
        Ok(Opened { calls, end })
    }
}

/// The connections of the Home of this node, which started with `first`.
pub(crate) fn beside(
    node: &CarrierNode,
    signer: impl Into<elastos_identity::DidSigner>,
    data: &Path,
    registry: Weak<ProviderRegistry>,
    first: (String, Arc<dyn ProviderCarrierInvoker>),
) -> anyhow::Result<Arc<Lines>> {
    let opener = HomeOpener {
        beside: Beside::new(node, signer, data, registry)?,
        data: data.to_path_buf(),
    };
    Ok(Lines::new(data, first, Box::new(opener)))
}

/// Puts the choice between two connections in front of this node's calls. The
/// second one opens by itself, so a slow module does not hold up Home.
pub async fn start(
    node: &mut CarrierNode,
    signer: impl Into<elastos_identity::DidSigner>,
    data: &Path,
    registry: &Arc<ProviderRegistry>,
) -> anyhow::Result<Arc<Lines>> {
    let first = match module::read_choice(data) {
        Ok(choice) => choice.bundle_cid.unwrap_or_else(|| BUILT_IN.into()),
        Err(_) => String::new(),
    };
    let weak = Arc::downgrade(registry);
    let calls = CarrierProviderInvoker::with_carrier_node_and_registry(node, weak.clone());
    let lines = beside(node, signer, data, weak, (first, Arc::new(calls)))?;
    lines.run();
    node.lines = Some(lines.clone());
    registry.set_carrier_invoker(lines.clone()).await;
    let opening = lines.clone();
    tokio::spawn(async move { opening.open_chosen().await });
    Ok(lines)
}

#[cfg(test)]
#[path = "connection_lines_unit_tests.rs"]
mod tests;
