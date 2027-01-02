//! Browser for its sealed app: Home's service `browser`.
//!
//! The app has no connection, no key and no address of Home. It says what the
//! person wants (`open`, `new-tab`, `choose`) and reads how things stand
//! (`state`). This module does it through the same handlers as the Browser
//! page, with a launch token of the app's run that never leaves this process.
//! So every check, every record of what happened and the one Engine a person
//! may have are the same for both.
//!
//! What the Browser page keeps in its script stands here, one [`Run`] for each
//! run of the app: the way from an address to an open page, the look at the
//! page every few seconds, and the close that has to come through also when the
//! app is gone. The picture of the page goes from the Engine to Home's own page
//! ([`display`]); the app names it and never sees it.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use axum::body::to_bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use elastos_compute::providers::screen::words::{Refused, Why};
use elastos_compute::providers::screen::Question;
use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch, Notify};

use super::gateway_browser as page;
use super::gateway_browser_internet as permission;
use super::gateway_home_token::{
    issue_home_projection_launch_token_with_context, renew_browser_launch_for_home,
    require_carried_home_launch_token, HomeLaunchTokenContext,
};
use super::{GatewayState, BROWSER_CAPSULE_ID};

/// A look at an open page while somebody looks at the app, as the Browser page does.
const LOOK: Duration = Duration::from_millis(2_500);
/// The next looks after the person did something.
const LOOKS_AFTER_A_DEED: [Duration; 3] = [
    Duration::from_millis(300),
    Duration::from_millis(900),
    Duration::from_millis(1_800),
];
/// Nobody looks. The Engine ends after five minutes without a sign of life.
const SIGN_OF_LIFE: Duration = Duration::from_secs(60);
const SOMEBODY_LOOKS: Duration = Duration::from_secs(15);
const PERMISSION_LOOK: Duration = Duration::from_secs(2);
/// The next try to read a choice that could not be read.
const CHOICE_LOOK: Duration = Duration::from_secs(2);
/// One lost answer is no lost page.
const LOST_AFTER: u32 = 3;
const CLOSE_AGAIN: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(7),
    Duration::from_secs(20),
    Duration::from_secs(60),
];
const MAX_ANSWER: usize = 4 * 1024 * 1024;
const MAX_RUNS: usize = 256;
/// What the Engine takes for a website, as for the Browser page.
const MAX_GIVEN_FILE: usize = 16 * 1024 * 1024;
const MAX_FILE_PART: usize = 512 * 1024;
/// One message to another computer has at most 256 KiB, with the file in base64
/// and all that belongs to it. A larger file goes there in parts.
const MAX_WHOLE_FILE_ELSEWHERE: usize = 180 * 1024;
const FILE_PART_ELSEWHERE: usize = 128 * 1024;
const DEFAULT_ADDRESS: &str = "https://ela.city/";
/// The events of a person's hands. Everything else of the Engine has an
/// operation of its own or none.
const HANDS: [&str; 7] = [
    "click",
    "wheel",
    "key",
    "key_combo",
    "mouse",
    "paste_text",
    "resize",
];

fn refused<T>(why: Why, said: impl Into<String>) -> Result<T, Refused> {
    Err(Refused::new(why, said))
}

/// Home's own question for an operation that needs one.
pub(in crate::api) fn question(operation: &str) -> Option<Question> {
    (operation == "forget-everything").then(|| Question {
        title: say!("server.reset_browser").into(),
        text: say!("server.you_are_signed_out_of_every_website_cookies").into(),
        yes: "Reset Browser".into(),
        danger: true,
        passkey: None,
        request: None,
        noted: None,
        sign_in: None,
    })
}

/// What Home's page needs to know about the runs of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::api) struct Changed {
    pub data_dir: PathBuf,
    pub run: String,
}

fn news() -> &'static broadcast::Sender<Changed> {
    static NEWS: OnceLock<broadcast::Sender<Changed>> = OnceLock::new();
    NEWS.get_or_init(|| broadcast::channel(256).0)
}

/// Tells whenever `state` of a run has something new.
pub(in crate::api) fn changes() -> broadcast::Receiver<Changed> {
    news().subscribe()
}

/// A run by its Home and its own name.
type Key = (PathBuf, String);

#[derive(Default)]
struct Runs {
    open: BTreeMap<Key, Arc<Run>>,
    /// A closed window can still have an Engine saving this person's pages.
    closing: BTreeMap<Key, String>,
    /// Runs that are over. A call that was under way starts none of them again.
    over: std::collections::VecDeque<Key>,
}

static ENGINE_ENDED: Notify = Notify::const_new();

fn runs() -> MutexGuard<'static, Runs> {
    static RUNS: OnceLock<Mutex<Runs>> = OnceLock::new();
    held(RUNS.get_or_init(Mutex::default))
}

/// One Home has one name here, whatever way leads to its folder.
fn key(data_dir: &std::path::Path, name: &str) -> Key {
    let home = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    (home, name.to_string())
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|error| error.into_inner())
}

/// Home's own address, for what the machine of the Engine is told about it.
pub(in crate::api) fn note_home_address(data_dir: &std::path::Path, address: &str) {
    let host = url::Url::parse(address).ok().and_then(|url| {
        let host = url.host_str()?.to_string();
        Some(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        })
    });
    if let Some(host) = host {
        held(home_addresses()).insert(data_dir.to_path_buf(), host);
    }
}

fn home_addresses() -> &'static Mutex<BTreeMap<PathBuf, String>> {
    static ADDRESSES: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());
    &ADDRESSES
}

/// Which Engine shows the pages, and which way they go out. Empty is automatic
/// and this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Choice {
    display: String,
    way_out: String,
}

/// What Home knows of the choice. `None` is a half that could not be read and
/// that the person has not chosen again. It is not the empty one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Known {
    display: Option<String>,
    way_out: Option<String>,
}

/// The largest file of a choice.
const MAX_CHOICE: u64 = 4_096;
const CHOOSE_AGAIN: &str = say!("server.your_choice_of_display_and_connection_could");

impl Known {
    fn read(state: &GatewayState, context: &HomeLaunchTokenContext) -> Self {
        Self::kept(state, context).unwrap_or_else(|error| {
            tracing::warn!(%error, "Browser's choice of display and way out could not be read");
            Self::default()
        })
    }

    /// The choice from before. Whoever never chose has the usual one.
    fn kept(state: &GatewayState, context: &HomeLaunchTokenContext) -> anyhow::Result<Self> {
        let path = page::browser_choice_path(&state.data_dir, context)?;
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    display: Some(String::new()),
                    way_out: Some(String::new()),
                });
            }
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_CHOICE).read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn keep(&self, state: &GatewayState, context: &HomeLaunchTokenContext) -> anyhow::Result<()> {
        let path = page::browser_choice_path(&state.data_dir, context)?;
        crate::auth::atomic_write(&path, &serde_json::to_vec(self)?)
    }

    /// Websites never go out another way than the one that the person chose,
    /// so a page opens with a whole choice only.
    fn whole(&self) -> Option<Choice> {
        Some(Choice {
            display: self.display.clone()?,
            way_out: self.way_out.clone()?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Neutral,
    Warning,
    Bad,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Said {
    text: String,
    tone: Tone,
}

/// The Engine's session of this run.
#[derive(Clone, Debug)]
struct Open {
    page_id: String,
    cleanup_id: String,
    display: Value,
    /// What Home's page checks the way of the picture against.
    proof: Value,
    /// Home's page has used the offer that came with the session.
    display_used: bool,
    attach: Option<(String, String)>,
    /// What the Engine said last.
    status: Value,
    /// `None` until the Engine answered whether it has tabs.
    tabs: Option<bool>,
    lost: u32,
    choice: Choice,
    headings: BTreeMap<String, Heading>,
}

/// A tab that has an address of the person and still stands on the page before.
#[derive(Clone, Debug)]
struct Heading {
    from: String,
    to: String,
}

#[derive(Clone, Debug, Default)]
enum Stage {
    #[default]
    Closed,
    Opening {
        since: Instant,
        address: String,
        /// The page before this one still ends.
        before: bool,
    },
    Open(Box<Open>),
    /// The Engine has not confirmed the end yet. No new one starts before that.
    Closing(Box<Open>),
}

#[derive(Debug, Default)]
struct Inner {
    stage: Stage,
    choice: Known,
    goal: Option<Goal>,
    /// The goal that `drive` has taken, until its page is there or on its way.
    led_to: Option<String>,
    /// The person's request in Inbox, and the address that waits for it.
    asked: Option<Asked>,
    permission: Permission,
    said: Option<Said>,
    gathering: Option<Gathering>,
    acted: u64,
    /// Grows when the person opens or closes. A late failure of before is unsaid.
    course: u64,
}

/// The address that opens as soon as it can.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Goal {
    address: String,
    /// The page that is open does not take it. It needs a session of its own.
    anew: bool,
}

impl Goal {
    fn new(address: String) -> Self {
        Self {
            address,
            anew: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Asked {
    request: String,
    address: Option<String>,
    until: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Permission {
    #[default]
    Unknown,
    /// Nobody asked yet.
    Never,
    Asked,
    On,
    /// The person said no, or took it back.
    Off,
}

/// A file for a website, while its parts come in.
#[derive(Debug)]
struct Gathering {
    request: String,
    name: String,
    media_type: String,
    size: usize,
    bytes: Vec<u8>,
}

struct Run {
    /// Home's state without its providers. A run is on record until its app has
    /// closed, and Home ends only when nobody keeps those.
    state: GatewayState,
    providers: Weak<ProviderRegistry>,
    context: HomeLaunchTokenContext,
    name: String,
    instance: String,
    token: Mutex<String>,
    launch: String,
    inner: Mutex<Inner>,
    /// One way from an address to a page at a time, and one close.
    work: tokio::sync::Mutex<()>,
    connecting: tokio::sync::Mutex<()>,
    looked: Mutex<Option<Instant>>,
    wake: Notify,
    start_changed: Notify,
    over: watch::Sender<bool>,
    last: Mutex<Value>,
}

/// A handler said no.
#[derive(Clone, Debug, Default)]
struct No {
    status: u16,
    body: Value,
}

impl No {
    fn text(&self) -> &str {
        match &self.body {
            Value::String(text) => text,
            body => body["message"]
                .as_str()
                .or(body["error"].as_str())
                .unwrap_or_default(),
        }
    }

    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }

    fn session_over(&self) -> bool {
        self.status == 401
    }

    fn page_gone(&self) -> bool {
        self.status == 404
    }
}

async fn read(response: Response) -> Result<Value, No> {
    let status = response.status();
    let bytes = to_bytes(response.into_body(), MAX_ANSWER)
        .await
        .map_err(|_| No::default())?;
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes[..bytes.len().min(2_000)])));
    if status.is_success() {
        return Ok(body);
    }
    let no = No {
        status: status.as_u16(),
        body,
    };
    tracing::debug!(
        status = no.status,
        code = no.code(),
        "Browser was refused something"
    );
    Err(no)
}

/// Carries out one operation of the app's run `name`. The dispatcher has
/// checked the person, their session, the app and its right.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    name: &str,
    operation: &str,
    params: Value,
) -> Result<Value, Refused> {
    let run = run(state, context, name)?;
    run.look_now();
    let answer = match operation {
        "state" => Ok(run.facts(true).await),
        "choices" => run.choices().await,
        "ask-permission" => run.ask_permission(optional(&params, "address")?).await,
        "open" => run.open(&word(&params, "address")?, tab(&params)?).await,
        "back" | "forward" | "reload" | "stop" => run.steer(operation, tab(&params)?).await,
        "new-tab" => run.new_tab(optional(&params, "address")?).await,
        "show-tab" => run.tab_deed("show", tab(&params)?).await,
        "close-tab" => run.close_tab(tab(&params)?).await,
        "choose" => run.choose(&params).await,
        "close" => run.close_all().await,
        "seen" => run.seen().await,
        "give-file" => run.give_file(&params).await,
        "refuse-file" => run.refuse_file(&word(&params, "request")?).await,
        "answer-page" => run.answer_page(&params).await,
        "download-read" => run.read_download(&params).await,
        "download-drop" => run.drop_download(&params).await,
        "forget-everything" => run.forget_everything().await,
        _ => refused(Why::NotFound, "browser has no operation of this name"),
    };
    run.wake.notify_one();
    answer
}

/// The app's run is over: closed, signed out, locked or crashed. The Engine
/// ends and saves the person's profile, however long that takes.
pub(in crate::api) fn ended(data_dir: &std::path::Path, name: &str) {
    end(key(data_dir, name));
}

fn end(key: Key) {
    let mut runs = runs();
    if let Some(run) = runs.open.remove(&key) {
        runs.closing
            .insert(key.clone(), run.context.principal_id().to_owned());
        run.over.send_replace(true);
    }
    if runs.over.len() >= MAX_RUNS {
        runs.over.pop_front();
    }
    runs.over.push_back(key);
}

/// The process that runs the apps is gone, and all runs with it.
pub(in crate::api) fn all_ended(data_dir: &std::path::Path) {
    let (home, _) = key(data_dir, "");
    let of_this_home: Vec<_> = {
        let runs = runs();
        let keys = runs.open.keys().filter(|(of, _)| *of == home);
        keys.cloned().collect()
    };
    of_this_home.into_iter().for_each(end);
}

fn run(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    name: &str,
) -> Result<Arc<Run>, Refused> {
    let key = key(&state.data_dir, name);
    let mut runs = runs();
    if runs.over.contains(&key) {
        return refused(Why::Denied, say!("server.this_browser_is_closed"));
    }
    if let Some(run) = runs.open.get(&key) {
        // Another window of the same person joins the running app.
        if run.context.principal_id() == context.principal_id() {
            return Ok(run.clone());
        }
        return refused(
            Why::Denied,
            say!("server.another_person_opened_this_browser"),
        );
    }
    if runs.open.len() >= MAX_RUNS {
        return refused(
            Why::Unavailable,
            say!("server.too_many_apps_are_open_close_one_then_try"),
        );
    }
    let no_session = |error: anyhow::Error| {
        tracing::debug!(%error, "Browser app has no launch of its own");
        Refused {
            why: Why::Denied,
            said: say!("server.home_could_not_start_browser_for_your_account").into(),
        }
    };
    let token = issue_home_projection_launch_token_with_context(
        &state.data_dir,
        BROWSER_CAPSULE_ID,
        BROWSER_CAPSULE_ID,
        context,
    )
    .map_err(no_session)?;
    let launch = require_carried_home_launch_token(&state.data_dir, &token, &[BROWSER_CAPSULE_ID])
        .map_err(no_session)?
        .launch_id;
    let providers = state.provider_registry.as_ref().map(Arc::downgrade);
    let run = Arc::new(Run {
        state: GatewayState {
            provider_registry: None,
            ..state.clone()
        },
        providers: providers.unwrap_or_default(),
        context: context.clone(),
        name: name.to_string(),
        instance: format!("browser:{}", super::gateway_home_token::uuid_like_token()),
        token: Mutex::new(token),
        launch,
        inner: Mutex::new(Inner {
            choice: Known::read(state, context),
            ..Inner::default()
        }),
        work: tokio::sync::Mutex::new(()),
        connecting: tokio::sync::Mutex::new(()),
        looked: Mutex::new(None),
        wake: Notify::new(),
        start_changed: Notify::new(),
        over: watch::channel(false).0,
        last: Mutex::new(Value::Null),
    });
    runs.open.insert(key, run.clone());
    tokio::spawn(run.clone().keep());
    tokio::spawn(run.clone().tell_the_app());
    Ok(run)
}

fn word(params: &Value, name: &str) -> Result<String, Refused> {
    match optional(params, name)? {
        Some(word) => Ok(word),
        None => refused(Why::Invalid, format!("{name} is missing")),
    }
}

fn optional(params: &Value, name: &str) -> Result<Option<String>, Refused> {
    match &params[name] {
        Value::Null => Ok(None),
        Value::String(word) if word.trim().is_empty() => Ok(None),
        Value::String(word) if word.len() <= 8_192 => Ok(Some(word.trim().to_string())),
        _ => refused(Why::Invalid, format!("{name} is not valid")),
    }
}

fn tab(params: &Value) -> Result<Option<String>, Refused> {
    optional(params, "tab")
}

/// The address a person typed, as a website address.
fn website(typed: &str) -> Result<String, Refused> {
    let typed = typed.trim();
    let bad = || Refused {
        why: Why::Invalid,
        said: say!("server.type_a_website_address_such_as_ela_city").into(),
    };
    let lower = typed.to_ascii_lowercase();
    let candidate = if let Some(rest) = lower.strip_prefix("tls://") {
        format!("https://{}", &typed[typed.len() - rest.len()..])
    } else if let Some(rest) = lower.strip_prefix("tcp://") {
        format!("http://{}", &typed[typed.len() - rest.len()..])
    } else if has_scheme(typed) {
        typed.to_string()
    } else {
        format!("https://{typed}")
    };
    let url = url::Url::parse(&candidate).map_err(|_| bad())?;
    if !matches!(url.scheme(), "http" | "https") {
        return refused(
            Why::Invalid,
            say!("server.browser_opens_addresses_that_begin_with_http"),
        );
    }
    match url.host_str() {
        Some(host) if !host.is_empty() && !host.contains(' ') => Ok(url.to_string()),
        _ => Err(bad()),
    }
}

/// `name:` in front, but not `name:80`, which is a computer and its door.
fn has_scheme(typed: &str) -> bool {
    let Some((name, rest)) = typed.split_once(':') else {
        return false;
    };
    let letters = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let is_door =
        !digits.is_empty() && matches!(rest.as_bytes().get(digits.len()), None | Some(b'/'));
    letters && !is_door
}

#[path = "gateway_browser_app/deeds.rs"]
mod deeds;

impl Run {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        held(&self.inner)
    }

    fn look_now(&self) {
        *held(&self.looked) = Some(Instant::now());
    }

    fn is_over(&self) -> bool {
        *self.over.borrow()
    }

    fn headers(&self) -> HeaderMap {
        let host = held(home_addresses()).get(&self.state.data_dir).cloned();
        let host = host.unwrap_or_else(|| "localhost".to_string());
        let token = held(&self.token).clone();
        let mut headers = HeaderMap::new();
        for (name, value) in [
            (header::HOST.as_str(), host.as_str()),
            (header::ORIGIN.as_str(), "null"),
            ("x-elastos-home-token", token.as_str()),
        ] {
            if let Ok(value) = HeaderValue::from_str(value) {
                headers.insert(
                    header::HeaderName::from_static(match name {
                        "host" => "host",
                        "origin" => "origin",
                        _ => "x-elastos-home-token",
                    }),
                    value,
                );
            }
        }
        headers
    }

    /// The launch goes on as long as the person's session does.
    fn renew(&self) -> bool {
        let mut headers = HeaderMap::new();
        let old = held(&self.token).clone();
        let Ok(value) = HeaderValue::from_str(&old) else {
            return false;
        };
        headers.insert("x-elastos-browser-renew-token", value);
        let data_dir = &self.state.data_dir;
        match renew_browser_launch_for_home(data_dir, &headers, BROWSER_CAPSULE_ID, &self.context) {
            Ok(Some(token)) => {
                *held(&self.token) = token;
                true
            }
            _ => false,
        }
    }

    /// Asks a handler, and once more with a renewed launch when it had run out.
    /// Home's state with its providers, for one step. A Home that ends has none.
    fn home(&self) -> GatewayState {
        GatewayState {
            provider_registry: self.providers.upgrade(),
            ..self.state.clone()
        }
    }

    async fn ask<F>(
        &self,
        handler: impl Fn(State<GatewayState>, HeaderMap) -> F,
    ) -> Result<Value, No>
    where
        F: std::future::Future<Output = Response>,
    {
        let answer = read(handler(State(self.home()), self.headers()).await).await;
        match answer {
            Err(no) if no.session_over() && self.renew() => {
                read(handler(State(self.home()), self.headers()).await).await
            }
            answer => answer,
        }
    }

    async fn engine(&self, page_id: &str, event: Value) -> Result<Value, No> {
        self.ask(|state, headers| {
            let body = json!({ "event": event });
            let input = serde_json::from_value(body).expect("an input event is a JSON value");
            page::browser_app_page_input(state, headers, Path(page_id.to_string()), Json(input))
        })
        .await
    }

    fn say(&self, tone: Tone, text: impl Into<String>) {
        self.inner().said = Some(Said {
            text: text.into(),
            tone,
        });
    }

    fn tell(&self) {
        let facts = self.facts_now();
        let mut last = held(&self.last);
        if *last != facts {
            *last = facts;
            let _ = news().send(Changed {
                data_dir: self.state.data_dir.clone(),
                run: self.name.clone(),
            });
        }
    }

    fn open_page(&self) -> Option<Open> {
        match &self.inner().stage {
            Stage::Open(open) => Some((**open).clone()),
            _ => None,
        }
    }

    fn page(&self) -> Result<Open, Refused> {
        match self.fitting_page() {
            Some(open) => Ok(open),
            None => refused(
                Why::Conflict,
                say!("server.no_page_is_open_type_a_website_address"),
            ),
        }
    }

    /// Changes what is kept of the page `id`, unless another one took its place.
    fn with_page<T>(&self, id: &str, change: impl FnOnce(&mut Open) -> T) -> Option<T> {
        self.inner().page_mut(id).map(change)
    }

    // -- what the app reads ---------------------------------------------------

    async fn facts(&self, fresh: bool) -> Value {
        if fresh {
            self.look_at_permission().await;
        }
        let facts = self.facts_now();
        *held(&self.last) = facts.clone();
        facts
    }

    /// The run with what is chosen now. A choice that could not be read is
    /// looked for once more, for whoever asks and before anything is said of it.
    fn inner_now(&self) -> MutexGuard<'_, Inner> {
        let mut inner = self.inner();
        if inner.choice.whole().is_none() {
            inner.choice = Known::kept(&self.state, &self.context).unwrap_or_default();
        }
        // A recovered choice leaves no hidden warning for Seen to dismiss.
        if matches!(&inner.said, Some(said) if said.text == CHOOSE_AGAIN)
            && inner.choice.whole().is_some()
        {
            inner.said = None;
        }
        inner
    }

    fn choice(&self) -> Known {
        self.inner_now().choice.clone()
    }

    fn whole_choice(&self) -> Result<Choice, Refused> {
        match self.choice().whole() {
            Some(choice) => Ok(choice),
            None => refused(Why::Conflict, CHOOSE_AGAIN),
        }
    }

    fn facts_now(&self) -> Value {
        let inner = self.inner_now();
        let unread = inner.choice.whole().is_none().then(|| Said {
            text: CHOOSE_AGAIN.into(),
            tone: Tone::Warning,
        });
        let permission = match inner.permission {
            Permission::Unknown => "unknown",
            Permission::Never => "never",
            Permission::Asked => "asked",
            Permission::On => "on",
            Permission::Off => "off",
        };
        let mut facts = json!({
            "permission": permission,
            "request": inner.asked.as_ref().map(|asked| asked.request.clone()),
            "stage": "closed",
            "display": inner.choice.display,
            "way_out": inner.choice.way_out,
            "said": inner.said.as_ref().or(unread.as_ref()).map(|said| json!({
                "text": said.text,
                "tone": match said.tone {
                    Tone::Neutral => "neutral",
                    Tone::Warning => "warning",
                    Tone::Bad => "bad",
                },
            })),
        });
        // The person reads the address that they asked for last, and sees no page of before.
        let goal = inner.goal.as_ref().map(|goal| &goal.address);
        let next = match &inner.stage {
            Stage::Open(_) => goal.or(inner.led_to.as_ref()),
            Stage::Closed if inner.permission == Permission::On => goal.or(inner.led_to.as_ref()),
            _ => goal,
        };
        match &inner.stage {
            Stage::Closed | Stage::Open(_) if next.is_some() => {
                facts["stage"] = json!("opening");
                facts["address"] = json!(next);
                facts["seconds"] = json!(0);
                facts["waits_for"] = json!("browser");
            }
            // What opens with the owner's yes, so nobody has to ask themselves where it went.
            Stage::Closed => {
                facts["address"] = json!(inner.asked.as_ref().map(|asked| &asked.address))
            }
            Stage::Opening {
                since,
                address,
                before,
            } => {
                facts["stage"] = json!("opening");
                facts["address"] = json!(next.unwrap_or(address));
                facts["seconds"] = json!(since.elapsed().as_secs());
                facts["waits_for"] = json!(match (address.is_empty(), before) {
                    (true, _) if next.is_none() => "end",
                    (true, _) | (false, true) => "before",
                    (false, false) => "browser",
                });
            }
            Stage::Open(open) => {
                facts["stage"] = json!("open");
                facts["picture"] = json!(open.picture());
                open.tell_about_the_page(&mut facts);
            }
            Stage::Closing(_) => facts["stage"] = json!("closing"),
        }
        facts
    }

    /// The Engines and the ways out that this person may use.
    async fn choices(&self) -> Result<Value, Refused> {
        let summary = self.summary(true).await.map_err(plain)?;
        let displays: Vec<Value> = displays(&summary)
            .map(|engine| json!({ "id": engine["id"], "name": display_name(engine) }))
            .collect();
        let alone = displays.len() <= 1
            && self::displays(&summary).next().is_none_or(|engine| {
                engine["backing_substrate"] != "remote_operator_vm"
                    && !text(engine, "id").starts_with("remote-engine-")
            });
        let ways: Vec<Value> = ways_out(&summary)
            .map(|way| json!({ "id": way["id"], "name": way_name(way) }))
            .collect();
        let choice = self.choice();
        // One display that is taken anyway is no choice.
        let show_displays = !(alone && choice.display.as_deref() == Some(""));
        Ok(json!({
            "displays": displays, "show_displays": show_displays, "ways_out": ways,
            "display": choice.display, "way_out": choice.way_out,
        }))
    }

    async fn summary(&self, with_others: bool) -> Result<Value, No> {
        self.ask(|state, headers| {
            let query = page::BrowserSummaryQuery {
                browser_instance: Some(self.instance.clone()),
                remote_services: (!with_others).then(|| "0".to_string()),
            };
            page::browser_app_summary(state, headers, Query(query))
        })
        .await
    }
}

/// A wait without an end is one that something else ends.
async fn sleep(wait: Duration) {
    match wait {
        Duration::MAX => std::future::pending().await,
        wait => tokio::time::sleep(wait).await,
    }
}

impl Open {
    fn from_answer(answer: &Value, choice: Choice) -> Option<Self> {
        let page = &answer["engine_page"];
        let cleanup = &answer["runtime_cleanup"];
        let display = &page["display_session"];
        let right = answer["schema"] == "elastos.browser.open-result/v1"
            && page["schema"] == "elastos.browser.engine.page/v1"
            && cleanup["schema"] == "elastos.browser.cleanup-handle/v1"
            && display["mode"] == "webrtc_remote_display";
        right.then(|| Self {
            page_id: text(page, "page_id").to_string(),
            cleanup_id: text(cleanup, "id").to_string(),
            display: display.clone(),
            proof: json!({
                "page_id": page["page_id"], "stream_id": page["stream_id"],
                "transport_proof": page["transport_proof"],
            }),
            display_used: false,
            attach: None,
            status: json!({
                "actual_url": page["actual_url"].as_str().or(page["url"].as_str()),
                "title": page["title"],
            }),
            tabs: None,
            lost: 0,
            choice,
            headings: BTreeMap::new(),
        })
    }

    /// The name of the picture, for `surface.shows`. It opens nothing by itself.
    fn picture(&self) -> String {
        use sha2::{Digest, Sha256};
        let name = Sha256::digest(format!("{}\n{}", self.page_id, self.cleanup_id));
        format!("browser:{}", hex::encode(&name[..16]))
    }

    fn take(&mut self, answer: &Value) {
        for name in [
            "actual_url",
            "title",
            "can_go_back",
            "can_go_forward",
            "tabs",
        ] {
            if !answer[name].is_null() {
                self.status[name] = answer[name].clone();
            }
        }
        // A null question closes the dialog. Partial updates can omit it.
        if let Some(notice) = answer.get("wallet_notice") {
            // What a site asked Wallet for in vain, in the words of the Engine.
            let known = text(notice, "schema") == "elastos.browser.wallet-notice/v1";
            self.status["wallet_notice"] = match known && !text(notice, "site").is_empty() {
                true => json!({
                    "id": text(notice, "id"), "about": text(notice, "about"),
                    "site": text(notice, "site"), "chain": text(notice, "chain"),
                }),
                false => Value::Null,
            };
        }
        if let Some(question) = answer.get("page_question") {
            self.status["page_question"] = match text(question, "kind") {
                "alert" | "confirm" | "beforeunload" | "prompt"
                    if question["schema"] == "elastos.browser.page-question/v1" =>
                {
                    json!({
                        "id": text(question, "id"), "kind": question["kind"],
                        "site": text(question, "site"), "message": text(question, "message"),
                        "default_text": text(question, "default_text"),
                    })
                }
                _ => Value::Null,
            };
        }
        // One that the person turned down is not asked again. The Engine tells only
        // the request of the tab in front, by a name that no other request has, and
        // the address that asked. An answer without a request closes the sheet.
        let chooser = &answer["file_chooser"];
        if chooser.is_object() {
            let request = &chooser["request_id"];
            let refused = request.is_string() && *request == self.status["file_refused"];
            self.status["file_chooser"] = match refused {
                true => Value::Null,
                false => chooser.clone(),
            };
        }
        let tabs = self.status["tabs"]["tabs"].as_array();
        self.headings.retain(|id, heading| {
            tabs.is_some_and(|tabs| {
                tabs.iter().any(|tab| {
                    tab["id"] == id.as_str()
                        && tab["loading"] == true
                        && text(tab, "url") == heading.from
                })
            })
        });
    }

    /// Only a command without a named tab goes to the tab in front.
    fn set_destination(&mut self, target: Option<&str>, address: Option<&str>) {
        let id = target.unwrap_or_else(|| text(&self.status["tabs"], "front"));
        let heading = address.and_then(|to| {
            let tab = self.tab(&json!(id))?;
            let from = text(tab, "url");
            (tab["loading"] == true && from != to).then(|| Heading {
                from: from.into(),
                to: to.into(),
            })
        });
        match heading {
            Some(heading) => self.headings.insert(id.into(), heading),
            None => self.headings.remove(id),
        };
    }

    /// The address that the person sees for this tab.
    fn address_of<'a>(&'a self, tab: &'a Value) -> &'a str {
        match self.headings.get(text(tab, "id")) {
            Some(heading) => &heading.to,
            None => text(tab, "url"),
        }
    }

    fn busy(&self) -> bool {
        let running = |list: &Value, name: &str, value: Value| {
            list.as_array()
                .is_some_and(|list| list.iter().any(|entry| entry[name] == value))
        };
        running(&self.status["tabs"]["tabs"], "loading", json!(true))
            || running(&self.status["tabs"]["downloads"], "state", json!("running"))
    }

    fn front(&self) -> Option<&Value> {
        self.tab(&self.status["tabs"]["front"])
    }

    fn tab(&self, id: &Value) -> Option<&Value> {
        let tabs = self.status["tabs"]["tabs"].as_array()?;
        tabs.iter().find(|tab| tab["id"] == *id)
    }

    fn address(&self) -> Option<String> {
        let address = match self.front() {
            Some(tab) => self.address_of(tab),
            None => text(&self.status, "actual_url"),
        };
        let website = address.starts_with("http://") || address.starts_with("https://");
        website.then(|| address.to_string())
    }

    fn tell_about_the_page(&self, facts: &mut Value) {
        let status = &self.status;
        let tab = |tab: &Value| {
            json!({
                "id": tab["id"], "address": self.address_of(tab), "title": text(tab, "title"),
                "loading": tab["loading"] == true, "failed": tab["failed"] == true,
                "can_go_back": tab["can_go_back"] == true, "can_go_forward": tab["can_go_forward"] == true,
            })
        };
        facts["many_tabs"] = json!(self.tabs == Some(true));
        match status["tabs"]["tabs"].as_array() {
            Some(tabs) if self.tabs == Some(true) => {
                facts["front"] = status["tabs"]["front"].clone();
                facts["tabs"] = tabs.iter().map(tab).collect();
                facts["downloads"] = status["tabs"]["downloads"].clone();
                facts["notice"] = status["tabs"]["notice"].clone();
            }
            _ => {
                let mut only = status.clone();
                only["id"] = json!("page");
                only["url"] = json!(text(status, "actual_url"));
                only["failed"] = json!(text(status, "actual_url").starts_with("chrome-error:"));
                facts["front"] = json!("page");
                facts["tabs"] = json!([tab(&only)]);
                facts["downloads"] = json!([]);
            }
        }
        if let Some((_, why)) = self.file_word() {
            facts["notice"] = json!(why);
        }
        facts["page_question"] = status["page_question"].clone();
        facts["wallet_notice"] = status["wallet_notice"].clone();
        facts["asks_file"] = match (self.asks_file(), self.wish()) {
            (Some((request, many)), Some(Ok((_, address)))) => json!({
                "request": request, "many": many, "address": address,
            }),
            _ => Value::Null,
        };
    }
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

fn displays(summary: &Value) -> impl Iterator<Item = &Value> {
    let adapters = summary["engine_adapter"]["adapters"].as_array();
    adapters.into_iter().flatten().filter(|engine| {
        !text(engine, "id").is_empty()
            && engine["direct_network"] == false
            && engine["wallet_injection"] == false
    })
}

fn display_name(engine: &Value) -> String {
    let own = [text(engine, "display_name"), text(engine, "label")];
    if let Some(name) = own.into_iter().find(|name| !name.is_empty()) {
        return name.to_string();
    }
    match text(engine, "backing_substrate") {
        "remote_operator_vm" | "operator_rbi" => "Another computer".into(),
        "local_microvm" | "host_policy_webview" => "This computer".into(),
        _ => "Page display".into(),
    }
}

fn ways_out(summary: &Value) -> impl Iterator<Item = &Value> {
    let exits = summary["net"]["exit_provider"]["remote_carrier_exits"].as_array();
    exits.into_iter().flatten().filter(|exit| {
        !text(exit, "id").is_empty()
            && exit["allowed_for_principal"] != false
            && exit["state"] != "expired"
    })
}

fn way_name(way: &Value) -> String {
    let own = ["contact_name", "display_name", "label"].map(|name| text(way, name).trim());
    let name = own.into_iter().find(|name| !name.is_empty());
    name.unwrap_or("Another connection").to_string()
}

/// The strongest separation that the chosen Engine offers.
fn guarantee(summary: &Value, display: &str) -> &'static str {
    let chosen = displays(summary).find(|engine| engine["id"] == *display);
    let of_one = chosen.map(|engine| &engine["supported_guarantee_levels"]);
    let levels = of_one
        .filter(|levels| levels.is_array())
        .unwrap_or(&summary["engine_adapter"]["supported_guarantee_levels"]);
    let has = |level: &str| {
        levels
            .as_array()
            .is_some_and(|levels| levels.contains(&json!(level)))
    };
    match (has("mechanism_microvm"), has("operator_rbi")) {
        (false, true) => "operator_rbi",
        _ => "mechanism_microvm",
    }
}

fn plain(no: No) -> Refused {
    Refused {
        why: match no.status {
            401 | 403 => Why::Denied,
            404 => Why::NotFound,
            409 => Why::Conflict,
            _ => Why::Unavailable,
        },
        said: words(&no),
    }
}

/// Why a page did not open, for the person.
fn words(no: &No) -> String {
    let nothing_started = {
        let effects = &no.body["outcome"]["effects"];
        ["page_acquired", "vm_acquired", "stream_acquired"]
            .iter()
            .all(|name| effects[name] == false)
    };
    let outcome = text(&no.body["outcome"], "state");
    let refusal = &no.body["refusal"];
    match no.code() {
        "browser_exit_off" => {
            return say!("server.this_home_lets_no_websites_out_turn_it_on").into()
        }
        "browser_internet_grant_required" => {
            return say!("server.browser_may_not_open_websites_you_can_change").into()
        }
        "browser_update_finishing" => {
            return say!("server.browser_opens_websites_again_when_the_update_2").into()
        }
        "launch_refused" if nothing_started && refusal["code"] == "insufficient_free_space" => {
            let size = |name: &str| refusal[name].as_u64().map(gigabytes);
            if let (Some(needed), Some(free)) = (size("required_bytes"), size("available_bytes")) {
                return format!(
                    say!("server.browser_needs_needed_of_free_space_on_the"),
                    needed = needed,
                    free = free
                );
            }
        }
        "browser_host_setup_required" => {
            let message = no.text();
            if !message.is_empty() {
                return message.chars().take(420).collect();
            }
        }
        "browser_capacity_unavailable" if nothing_started => {
            return say!("server.browser_is_already_open_in_another_window_or").into()
        }
        "profile_recovery_required" if nothing_started => {
            return say!("server.browsers_stored_data_was_not_set_up").into()
        }
        "profile_transfer_required" => return no.text().to_string(),
        "engine_not_ready" => {
            return match text(&no.body, "reason") {
                "artifact_invalid" => say!("server.browsers_files_are_damaged_close_home_run"),
                "host_unsupported" => say!("server.this_computer_cannot_run_the_part_that_shows"),
                "readiness_unsupported" => {
                    say!("server.the_chosen_display_needs_an_update_update_it")
                }
                "control_unavailable" => {
                    say!("server.the_chosen_display_does_not_answer_try_again")
                }
                _ => say!("server.browser_is_not_ready_yet_on_this_computer_try"),
            }
            .into()
        }
        "incompatible_engine_protocol" => {
            return say!("server.browser_and_the_chosen_display_have_different").into()
        }
        "incompatible_engine_capabilities" | "no_compatible_engine" => {
            return say!("server.browser_has_no_display_that_can_show_websites").into()
        }
        "engine_not_found" | "engine_unavailable" => {
            return say!("server.the_chosen_display_is_not_available_choose").into()
        }
        "exit_policy_blocked" => return say!("server.this_home_does_not_open_this_website").into(),
        "request_rejected" => return say!("server.browser_cannot_open_this_address").into(),
        _ => {}
    }
    match (outcome, no.status) {
        ("cleanup_pending", _) => say!("server.browser_did_not_start_and_home_still_cleans").into(),
        (_, 401) => say!("server.your_sign_in_ended_open_browser_again").into(),
        (_, 403) => say!("server.your_home_does_not_allow_this_page").into(),
        ("terminal_pre_effect_failure" | "terminal_post_effect_cleanup", _)
            if no.code() == "provider_error" && page::is_start_step_words(no.text()) =>
        {
            no.text().to_string()
        }
        ("terminal_post_effect_cleanup", _) if no.code() == "website_did_not_open" => {
            say!("server.this_website_did_not_open_check_the_address").into()
        }
        ("terminal_pre_effect_failure" | "terminal_post_effect_cleanup", _) => {
            say!("server.browser_did_not_start_try_again").into()
        }
        (_, 503) => say!("server.browser_is_not_available_right_now_try_again").into(),
        _ => say!("server.browser_could_not_do_this_try_again").into(),
    }
}

fn gigabytes(bytes: u64) -> String {
    match bytes {
        0..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!(
            "{}.{} GB",
            bytes / 1_000_000_000,
            bytes % 1_000_000_000 / 100_000_000
        ),
    }
}

// -- the picture, for Home's own page ------------------------------------------

/// Home's page shows the picture `picture` of the run `name` and speaks for the
/// person's hands. `message` is `connect`, `signal` or `input`.
pub(in crate::api) async fn display(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    name: &str,
    picture: &str,
    message: Value,
) -> Result<Value, Refused> {
    let over = || Refused {
        why: Why::NotFound,
        said: say!("server.this_picture_is_over").into(),
    };
    let key = key(&state.data_dir, name);
    let run = runs().open.get(&key).cloned().ok_or_else(over)?;
    if run.context.principal_id() != context.principal_id() {
        return Err(over());
    }
    // Read the generation after any earlier handover has finished.
    let kind = text(&message, "type");
    let _connecting = if kind == "connect" {
        Some(run.connecting.lock().await)
    } else {
        None
    };
    let open = run.fitting_page().filter(|open| open.picture() == picture);
    let open = open.ok_or_else(over)?;
    run.look_now();
    match kind {
        "connect" => {
            // Automatic recovery can replace only its own picture.
            if let Some(previous) = message.get("display_generation") {
                if open.display_used && previous != &open.display["display_generation"] {
                    return refused(
                        Why::Conflict,
                        say!("server.this_picture_is_shown_in_another_window_now"),
                    );
                }
            }
            run.connect(open).await
        }
        "signal" => run.signal(&open, message["signal"].clone()).await,
        "input" => run.hands(&open, message["event"].clone()).await,
        _ => refused(Why::Invalid, "A picture has no message of this kind"),
    }
}

/// What Home's page says about the picture of one run.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PictureMessage {
    run: String,
    picture: String,
    message: Value,
}

/// `POST /api/apps/browser/picture`, for the page of Home that draws the
/// app's screen. It holds the launch token of this app; the app has none.
pub(super) async fn picture_route(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(asked): Json<PictureMessage>,
) -> Response {
    let context = super::gateway_home_token::require_drawn_app_launch_context;
    let answer = match context(&state.data_dir, &headers, BROWSER_CAPSULE_ID) {
        Ok(context) => display(&state, &context, &asked.run, &asked.picture, asked.message).await,
        Err(error) => {
            tracing::debug!(%error, "a picture was asked for without Browser's launch");
            refused(
                Why::Denied,
                say!("server.open_browser_again_to_see_this_page"),
            )
        }
    };
    let (status, body) = match answer {
        Ok(answer) => (StatusCode::OK, answer),
        Err(refusal) => {
            let (status, why) = match refusal.why {
                Why::Denied => (StatusCode::FORBIDDEN, "denied"),
                Why::NotFound => (StatusCode::NOT_FOUND, "not_found"),
                Why::Invalid => (StatusCode::BAD_REQUEST, "invalid"),
                Why::Conflict => (StatusCode::CONFLICT, "conflict"),
                Why::Unavailable | Why::Timeout | Why::Internal => {
                    (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
                }
            };
            (status, json!({ "why": why, "said": refusal.said }))
        }
    };
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

impl Run {
    async fn webrtc(&self, open: &Open, body: Value) -> Result<Value, No> {
        self.ask(|state, headers| {
            let body = serde_json::from_value(body.clone());
            let id = open.page_id.clone();
            async move {
                match body {
                    Ok(body) => {
                        page::browser_app_page_webrtc(state, headers, Path(id), Json(body)).await
                    }
                    Err(_) => StatusCode::BAD_REQUEST.into_response(),
                }
            }
        })
        .await
    }

    /// The first page of Home takes the offer that came with the session. Every
    /// other one gets a fresh pair, and the one before it ends.
    async fn connect(&self, open: Open) -> Result<Value, Refused> {
        let taken = self.with_page(&open.page_id, |kept| {
            std::mem::replace(&mut kept.display_used, true)
        });
        let mut display = open.display.clone();
        if taken == Some(true) {
            let generation = text(&display, "display_generation").to_string();
            let request = match &open.attach {
                Some((of, request)) if *of == generation => request.clone(),
                _ => generation
                    .strip_prefix("display:")
                    .unwrap_or_default()
                    .to_string(),
            };
            let asked = json!({
                "type": "display_attach", "request_id": request, "display_generation": generation,
            });
            let fresh = self.webrtc(&open, asked).await;
            let fresh = match fresh {
                Ok(fresh) => fresh,
                Err(no) => {
                    // A failed try is over. The next one is a new request.
                    if no.code() == "display_attach_failed" {
                        let next = super::gateway_home_token::uuid_like_token();
                        self.with_page(&open.page_id, |kept| {
                            kept.attach = Some((generation, next))
                        });
                    }
                    return refused(
                        Why::Unavailable,
                        say!("server.the_picture_did_not_come_back_try_again"),
                    );
                }
            };
            for part in ["display_generation", "initial_offer", "audio_offer"] {
                display[part] = fresh[part].clone();
            }
            self.with_page(&open.page_id, |kept| kept.display = display.clone());
        }
        // Home's page speaks to this function only, not to an address.
        if let Some(display) = display.as_object_mut() {
            display.remove("signaling_url");
        }
        Ok(json!({ "display": display, "page": open.proof }))
    }

    async fn signal(&self, open: &Open, signal: Value) -> Result<Value, Refused> {
        let kind = text(&signal, "type");
        if !matches!(kind, "answer" | "candidate" | "end_of_candidates") {
            return refused(Why::Invalid, "This is no signal of a picture");
        }
        if signal["display_generation"] != open.display["display_generation"] {
            return refused(
                Why::Conflict,
                say!("server.this_picture_is_shown_in_another_window_now"),
            );
        }
        self.webrtc(open, signal).await.map_err(plain)
    }

    async fn hands(&self, open: &Open, event: Value) -> Result<Value, Refused> {
        if !HANDS.contains(&text(&event, "type")) {
            return refused(Why::Invalid, "This is nothing that a person's hands do");
        }
        let resizes = event["type"] == "resize";
        let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
        if resizes {
            self.with_page(&open.page_id, |kept| {
                kept.take(&answer);
                if answer["accepted"] == true {
                    for side in ["width", "height"] {
                        kept.display[side] = answer[side].clone();
                    }
                }
            });
        } else {
            self.inner().take_deed(&open.page_id, &answer, |_| {});
        }
        self.wake.notify_one();
        Ok(json!({
            "accepted": answer["accepted"], "width": answer["width"], "height": answer["height"],
            "resize_error": answer["resize_error"],
        }))
    }
}

#[cfg(test)]
pub(super) async fn navigate_for_test(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    name: &str,
) {
    let run = run(state, context, name).unwrap();
    let open = run.page().unwrap();
    let _reply = run.go(&open, "https://example.com/", None).await.unwrap();
    assert_eq!(
        run.page().unwrap().address().as_deref(),
        Some("https://example.com/")
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_compute::providers::screen::words::{operations, Kind, Service};

    #[test]
    fn a_typed_address_becomes_a_website_or_a_word_about_it() {
        for (typed, website_is) in [
            ("ela.city", "https://ela.city/"),
            ("  ela.city/a b ", "https://ela.city/a%20b"),
            ("example.com:8443/x", "https://example.com:8443/x"),
            ("HTTP://Example.com", "http://example.com/"),
            ("tls://example.com:443/x?y#z", "https://example.com/x?y#z"),
            ("tcp://example.com:8080", "http://example.com:8080/"),
            ("bücher.example", "https://xn--bcher-kva.example/"),
        ] {
            assert_eq!(website(typed).unwrap(), website_is, "{typed}");
        }
        for typed in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:a@b.c",
            "two words",
            "https://",
            "data:text/html,x",
            "chrome://settings",
        ] {
            let refusal = website(typed).unwrap_err();
            assert_eq!(refusal.why, Why::Invalid, "{typed}");
        }
    }

    #[test]
    fn no_word_for_the_person_names_what_is_behind_browser() {
        let codes = [
            "browser_exit_off",
            "browser_internet_grant_required",
            "browser_update_finishing",
            "launch_refused",
            "browser_capacity_unavailable",
            "profile_recovery_required",
            "engine_not_ready",
            "incompatible_engine_protocol",
            "incompatible_engine_capabilities",
            "no_compatible_engine",
            "engine_not_found",
            "engine_unavailable",
            "exit_policy_blocked",
            "request_rejected",
            "runtime_error",
            "",
        ];
        let reasons = [
            "artifact_invalid",
            "host_unsupported",
            "readiness_unsupported",
            "control_unavailable",
            "x",
        ];
        let states = [
            "terminal_pre_effect_failure",
            "terminal_post_effect_cleanup",
            "cleanup_pending",
            "",
        ];
        for code in codes {
            for reason in reasons {
                for state in states {
                    for status in [400, 401, 403, 404, 409, 500, 503] {
                        let effects = json!({"page_acquired": false, "vm_acquired": false, "stream_acquired": false});
                        let no = No {
                            status,
                            body: json!({
                                "code": code, "reason": reason,
                                "message": "Runtime adapter 10.0.0.1: network DID carrier internet",
                                "outcome": { "state": state, "effects": effects },
                                "refusal": { "code": "insufficient_free_space", "required_bytes": 9_300_000_000_u64, "available_bytes": 512_000_000 },
                            }),
                        };
                        let said = words(&no);
                        assert!(!said.is_empty() && said.len() < 200, "{said}");
                        let lower = said.to_lowercase();
                        for word in [
                            "internet", "network", "carrier", "did:", "runtime", "adapter",
                            "engine", " vm", "10.0.0.1",
                        ] {
                            assert!(!lower.contains(word), "{code}/{status}: {said}");
                        }
                    }
                }
            }
        }
        assert_eq!(gigabytes(9_300_000_000), "9.3 GB");
    }

    #[test]
    fn a_failed_step_of_the_start_is_named_in_plain_words() {
        let said = |diagnostic: &str| {
            words(&No {
                status: 500,
                body: page::engine_failure_for_test(diagnostic),
            })
        };
        for (step, part) in [
            ("link", "the connection to Home"),
            ("profile", "the stored data"),
            ("display", "the display"),
            ("sound", "the sound"),
            ("pages", "the part that loads websites"),
            ("picture", "the picture"),
            ("control", "the controls"),
        ] {
            assert_eq!(
                said(&format!(
                    "Browser VM guest control HTTP 503: Browser start step failed: {step}"
                )),
                format!(
                    "A part of Browser is not ready: {part}. Browser did not start. Try again."
                )
            );
        }
        // Browser runs, and its first page came late.
        let page = "Browser did not open the page. Try again.";
        for (late, part) in [
            (
                "timed out waiting for legacy Selkies SDP offer",
                "the picture",
            ),
            ("Selkies WebSocket connect timed out", "the picture"),
            ("Selkies WebSocket handshake timed out", "the picture"),
            ("timed out waiting for Selkies audio SDP offer", "the sound"),
            (
                "Browser VM stack did not become ready: fetch failed",
                "the part that loads websites or the picture",
            ),
            (
                "timed out waiting for browser CDP response Runtime.evaluate",
                "the part that loads websites",
            ),
        ] {
            assert_eq!(
                said(&format!("Browser VM guest control HTTP 503: {late}")),
                format!("A part of Browser is not ready: {part}. {page}"),
                "{late}"
            );
        }
        for late in [
            "Browser VM guest control HTTP 503: Browser VM page open timed out after 105000 ms",
            "Browser VM control HTTP response timed out",
        ] {
            assert_eq!(said(late), page, "{late}");
        }
        assert_eq!(
            said("timed out waiting for browser CDP response Page.navigate"),
            "This website did not open. Check the address, or try again."
        );
        assert_eq!(
            said("timed out opening Browser VM guest page via control port 19092: gone"),
            "Browser did not start. Try again."
        );
        assert_eq!(
            said("Browser start step failed: /private/path"),
            "Browser did not start. Try again."
        );
    }

    #[test]
    fn a_question_belongs_to_exactly_the_operations_that_need_one() {
        for (operation, kind) in operations(Service::Browser) {
            assert_eq!(
                question(operation).is_some(),
                *kind == Kind::HomeAsks,
                "{operation}"
            );
        }
        assert_eq!(question("open the door"), None);
    }

    #[test]
    fn a_file_that_a_person_turned_down_is_not_asked_for_again() {
        let page = json!({
            "schema": "elastos.browser.engine.page/v1", "page_id": "page:1", "url": "https://ela.city/",
            "display_session": { "mode": "webrtc_remote_display" },
        });
        let answer = json!({
            "schema": "elastos.browser.open-result/v1", "engine_page": page,
            "runtime_cleanup": { "schema": "elastos.browser.cleanup-handle/v1", "id": "cleanup:1" },
        });
        let mut open = Open::from_answer(&answer, Choice::default()).unwrap();
        let asks = |id: &str| json!({ "file_chooser": { "pending": true, "request_id": id, "multiple": false, "address": "https://ela.city/" } });
        open.take(&asks("file-chooser:1"));
        assert_eq!(open.asks_file(), Some(("file-chooser:1".into(), false)));
        open.status["file_chooser"] = Value::Null;
        open.status["file_refused"] = json!("file-chooser:1");
        open.take(&asks("file-chooser:1"));
        assert_eq!(open.asks_file(), None);
        open.take(&asks("file-chooser:2"));
        assert!(open.asks_file().is_some());
        // A late answer to the first one takes nothing from the second.
        open.file_answered("file-chooser:1");
        assert!(open.asks_file().is_some());
        open.file_answered("file-chooser:2");
        assert_eq!(open.asks_file(), None);
        for wrong in ["schema", "engine_page", "runtime_cleanup"] {
            let mut answer = answer.clone();
            answer[wrong] = json!({});
            assert!(
                Open::from_answer(&answer, Choice::default()).is_none(),
                "{wrong}"
            );
        }
    }
}
