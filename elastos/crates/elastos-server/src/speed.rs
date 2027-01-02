//! Home's own stopwatch and scale.
//!
//! `elastos/perf-budgets.json` is the one place that names what every Home is
//! promised: how fast an app opens, how big it and its helper may be, and how
//! much memory an idle Home needs. The performance gate holds a release to it
//! on the test computers. This module checks the same limits on a person's
//! home server or desktop computer. It times each opening and
//! its steps, times the files of the pages, weighs Home's programs now and
//! then, and says so when a limit is lost or has little room left.
//!
//! What it keeps are numbers, app names and dates. It never keeps what a person
//! opened, wrote or looked at, and it sends nothing anywhere. A reading decides
//! nothing: no check, start or answer depends on it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

mod scale;
pub use scale::{weigh, Program, Weight};

const MIB: f64 = 1024.0 * 1024.0;
/// The last openings and page files that count. Older ones say little about
/// how Home is now.
const KEPT_OPENINGS: usize = 32;
const KEPT_PAGE_FILES: usize = 512;
/// One process serves one Home. A test process has many short ones.
const KEPT_HOMES: usize = 64;
/// A page asks for the picture of the app on screen every two seconds. One that
/// did not ask for this long showed something else, and nobody waited meanwhile.
const LEFT: Duration = Duration::from_secs(60);
const KEPT_DAYS: usize = 90;
/// How often a running Home weighs itself.
const WATCH: Duration = Duration::from_secs(10 * 60);
/// A program that compiles an app has ended long before this: it has 30 seconds.
const COMPILES: Duration = Duration::from_secs(60);

/// The promise, as the one table names it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub standard_app_package_mib: u32,
    pub first_app_open_ms: u32,
    pub app_helper_memory_mib: u32,
    pub home_idle_memory_mib: u32,
    /// A limit that holds with less than this much of it to spare is close to
    /// being lost, and is named before it is.
    pub room_percent: u32,
}

pub fn limits() -> Limits {
    serde_json::from_str(include_str!("../../../perf-budgets.json"))
        .expect("elastos/perf-budgets.json names every limit")
}

/// One part of an answer and how long it took.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub ms: f64,
}

struct Timeline {
    begun: Instant,
    last: Instant,
    local_pid: Option<u32>,
    runtime_pid: Option<u32>,
    steps: Vec<Step>,
}

tokio::task_local! {
    static TIMELINE: RefCell<Timeline>;
}

fn ms(time: Duration) -> f64 {
    (time.as_secs_f64() * 10_000.0).round() / 10.0
}

/// The part of the answer that ends here gets this name. Outside of a timed
/// request it does nothing.
pub(crate) fn step(name: &'static str) {
    let _ = TIMELINE.try_with(|line| {
        let mut line = line.borrow_mut();
        let now = Instant::now();
        let took = ms(now - line.last);
        line.last = now;
        line.steps.push(Step {
            name: name.into(),
            ms: took,
        });
    });
}

/// The steps that the app Runtime reported for its share of this answer. They
/// lie inside the step that waited for it.
pub(crate) fn steps_of_runtime(headers: &axum::http::HeaderMap) {
    let told = headers
        .get(SERVER_TIMING)
        .and_then(|value| value.to_str().ok())
        .map(parse_server_timing)
        .unwrap_or_default();
    let _ = TIMELINE.try_with(|line| {
        let mut line = line.borrow_mut();
        line.runtime_pid = headers
            .get(WORKER_PID)
            .and_then(|pid| pid.to_str().ok()?.parse::<u32>().ok())
            .filter(|pid| *pid > 0);
        line.steps.extend(told.into_iter().map(|step| Step {
            name: format!("runtime-{}", step.name),
            ms: step.ms,
        }));
    });
}

// Only the app Runtime sends this to Home. The browser gets the timing steps alone.
const WORKER_PID: &str = "x-elastos-worker-pid";
const SERVER_TIMING: &str = "server-timing";

/// The start of this process, part by part.
static START: Mutex<Option<Timeline>> = Mutex::new(None);
static READY: std::sync::OnceLock<f64> = std::sync::OnceLock::new();

/// Home's start: until it answered, and how long each part took. Parts that ran
/// side by side have their own times, so the parts add up to more than the whole.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Start {
    pub ready_ms: Option<f64>,
    pub steps: Vec<Step>,
}

/// The first thing the program does.
pub fn begin() {
    let now = Instant::now();
    *START.lock().unwrap_or_else(|err| err.into_inner()) = Some(Timeline {
        begun: now,
        last: now,
        local_pid: None,
        runtime_pid: None,
        steps: Vec::new(),
    });
}

/// The part of the start that ends here gets this name.
pub fn start_step(name: &str) {
    let mut start = START.lock().unwrap_or_else(|err| err.into_inner());
    // A process runs on for months. Its start has an end.
    let Some(line) = start.as_mut().filter(|line| line.steps.len() < 64) else {
        return;
    };
    let now = Instant::now();
    let took = ms(now - line.last);
    line.last = now;
    line.steps.push(Step {
        name: name.into(),
        ms: took,
    });
}

/// A part of the start that runs beside others.
pub fn start_part<'a, T: 'a>(
    name: &'static str,
    work: impl std::future::Future<Output = T> + Send + 'a,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>> {
    Box::pin(async move {
        let begun = Instant::now();
        let done = work.await;
        let took = ms(begun.elapsed());
        let mut start = START.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(line) = start.as_mut().filter(|line| line.steps.len() < 64) {
            line.steps.push(Step {
                name: name.into(),
                ms: took,
            });
        }
        drop(start);
        done
    })
}

/// This process is ready. Its parts go to the log, longest first, and to
/// `elastos speed`.
pub fn started(what: &str) {
    start_step("ready");
    let begun = {
        let start = START.lock().unwrap_or_else(|err| err.into_inner());
        start.as_ref().map(|line| line.begun)
    };
    let Some(total) = begun.map(|begun| ms(begun.elapsed())) else {
        return;
    };
    let _ = READY.set(total);
    let mut steps = start_steps().steps;
    steps.sort_by(|left, right| right.ms.total_cmp(&left.ms));
    let parts = steps
        .iter()
        .take(20)
        .map(|step| format!("{} {:.0}", step.name, step.ms))
        .collect::<Vec<_>>();
    eprintln!(
        "[speed] {what} was ready after {total:.0} ms: {}",
        parts.join(", ")
    );
}

fn start_steps() -> Start {
    let start = START.lock().unwrap_or_else(|err| err.into_inner());
    let steps = start.as_ref().map(|line| line.steps.clone());
    Start {
        ready_ms: READY.get().copied(),
        steps: steps.unwrap_or_default(),
    }
}

/// The header browsers show beside a request, by its published form:
/// `name;dur=milliseconds`, separated by commas.
fn server_timing(steps: &[Step]) -> String {
    let parts = steps
        .iter()
        .map(|step| format!("{};dur={:.1}", step.name, step.ms));
    parts.collect::<Vec<_>>().join(", ")
}

fn parse_server_timing(text: &str) -> Vec<Step> {
    // Only our own Runtime writes this, and only in this form.
    text.split(',')
        .take(32)
        .filter_map(|part| {
            let (name, ms) = part.trim().split_once(";dur=")?;
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
            let ms = ms.parse::<f64>().ok().filter(|ms| ms.is_finite())?;
            (name.len() <= 40 && name.chars().all(plain)).then(|| Step {
                name: name.into(),
                ms,
            })
        })
        .collect()
}

/// Times a request and tells its steps in the `Server-Timing` header, which the
/// developer tools of every browser show. It wraps routes that only Home's own
/// page or Home itself may call.
pub(crate) async fn timed(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let now = Instant::now();
    let line = RefCell::new(Timeline {
        begun: now,
        last: now,
        local_pid: None,
        runtime_pid: None,
        steps: Vec::new(),
    });
    let work = Box::pin(async {
        let mut answer = next.run(request).await;
        if let Some(pid) = TIMELINE.with(|line| line.borrow().local_pid) {
            answer.headers_mut().insert(WORKER_PID, pid.into());
        }
        step("answer");
        let steps = TIMELINE.with(|line| std::mem::take(&mut line.borrow_mut().steps));
        (answer, steps)
    });
    let (mut answer, steps) = TIMELINE.scope(line, work).await;
    if let Ok(value) = server_timing(&steps).parse() {
        answer.headers_mut().insert(SERVER_TIMING, value);
    }
    answer
}

/// One press on an app, from Home's side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Opening {
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_pid: Option<u32>,
    /// From the request to Home's answer.
    pub answered_ms: f64,
    /// From the request until the page painted (or received, without paint confirmation)
    /// the app's first picture, without a time in which nobody waited for it.
    /// Only a sealed app has one; a page draws itself.
    pub shown_ms: Option<f64>,
    /// Whether the browser confirmed painting the first frame.
    #[serde(default)]
    pub painted: bool,
    /// Whether the worker compiled the app during this opening (`Some(true)`),
    /// reused a prepared program (`Some(false)`), or did not report (`None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled: Option<bool>,
    pub steps: Vec<Step>,
}

struct Pending {
    /// The names under which the page may ask for this app's picture.
    names: Vec<String>,
    begun: Instant,
    /// When the page last asked for the picture.
    asked: Instant,
    /// Days since 1970, as in [`Day`].
    day: u64,
    opening: Opening,
}

struct Readings {
    home: PathBuf,
    openings: VecDeque<Pending>,
    page_files: VecDeque<f64>,
    /// The last weight of this Home while no app ran.
    at_rest: Option<Weight>,
    desktop_pid: Option<u32>,
    /// The helpers of the last look, and when each was first seen.
    helpers: HashMap<u32, Instant>,
    /// An app was started since Home runs.
    had_an_app: bool,
    /// The limits that are lost now, so that each is told once.
    told: Vec<&'static str>,
}

impl Readings {
    /// What each helper weighs that an app runs in. An app is compiled by the same
    /// program, in a process of its own that needs far more for that moment. So a
    /// helper counts when Home opened an app in it, or when it has run for longer
    /// than compiling can take.
    fn helpers_of_apps(&mut self, weight: &Weight) -> Vec<u64> {
        let opened = self.openings.iter();
        let opened: HashSet<u32> = opened.filter_map(|one| one.opening.worker_pid).collect();
        let before = std::mem::take(&mut self.helpers);
        let now = Instant::now();
        let counts = |helper: &&Program| {
            helper.pid.is_none_or(|pid| {
                let since = before.get(&pid).copied().unwrap_or(now);
                self.helpers.insert(pid, since);
                opened.contains(&pid) || now.duration_since(since) > COMPILES
            })
        };
        let helpers = weight.of_helpers().filter(counts);
        helpers.map(|helper| helper.bytes).collect()
    }
}

static READINGS: Mutex<Vec<Readings>> = Mutex::new(Vec::new());

fn with_home<R>(home: &Path, run: impl FnOnce(&mut Readings) -> R) -> R {
    let mut homes = READINGS.lock().unwrap_or_else(|err| err.into_inner());
    let place = homes.iter().position(|of| of.home == home);
    let place = place.unwrap_or_else(|| {
        if homes.len() >= KEPT_HOMES {
            homes.remove(0);
        }
        homes.push(Readings {
            home: home.to_path_buf(),
            openings: VecDeque::new(),
            page_files: VecDeque::new(),
            at_rest: None,
            desktop_pid: None,
            helpers: HashMap::new(),
            had_an_app: false,
            told: Vec::new(),
        });
        homes.len() - 1
    });
    run(&mut homes[place])
}

fn keep<T>(line: &mut VecDeque<T>, limit: usize, item: T) {
    if line.len() >= limit {
        line.pop_front();
    }
    line.push_back(item);
}

/// The step of the app Runtime that says the app ran already.
const JOINED: &str = "runtime-joined";
const COMPILED: &str = "runtime-compiled";
const PREPARED: &str = "runtime-prepared";
const KEPT_COMPILED: usize = 64;

struct WorkerReading {
    id: String,
    compiled: bool,
    pid: Option<u32>,
}

static WORKERS: Mutex<VecDeque<WorkerReading>> = Mutex::new(VecDeque::new());

/// Two windows of the same app can start at the same time.
pub(crate) fn note_compiled(id: &str, compiled: bool) {
    let mut entries = WORKERS.lock().unwrap_or_else(|err| err.into_inner());
    entries.retain(|one| one.id != id);
    keep(
        &mut entries,
        KEPT_COMPILED,
        WorkerReading {
            id: id.into(),
            compiled,
            pid: None,
        },
    );
}

pub(crate) fn note_worker(id: &str, pid: Option<u32>) {
    let mut entries = WORKERS.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(one) = entries.iter_mut().find(|one| one.id == id) {
        one.pid = pid;
    }
}

/// Consumes the compile status and attaches the worker to this launch only.
pub(crate) fn take_compiled(id: &str) -> Option<bool> {
    let mut entries = WORKERS.lock().unwrap_or_else(|err| err.into_inner());
    let pos = entries.iter().position(|one| one.id == id)?;
    let one = entries.remove(pos)?;
    let _ = TIMELINE.try_with(|line| line.borrow_mut().local_pid = one.pid);
    Some(one.compiled)
}

/// Home opened `app` and is about to answer. `names` are those under which its
/// page asks for the picture. Coming back to an app that runs already is no
/// opening: it starts nothing, and its time would hide a slow start.
pub(crate) fn opened(home: &Path, app: &str, id: &str, names: impl IntoIterator<Item = String>) {
    let line = TIMELINE.try_with(|line| {
        let line = line.borrow();
        (line.begun, line.steps.clone(), line.runtime_pid)
    });
    let Ok((begun, steps, worker_pid)) = line else {
        return;
    };
    if steps.iter().any(|step| step.name == JOINED) {
        return;
    }
    let compiled = if steps.iter().any(|step| step.name == PREPARED) {
        Some(false)
    } else if steps.iter().any(|step| step.name == COMPILED) {
        Some(true)
    } else {
        None
    };
    let pending = Pending {
        names: names.into_iter().collect(),
        begun,
        asked: Instant::now(),
        day: today(),
        opening: Opening {
            app: app.to_owned(),
            id: Some(id.into()),
            worker_pid,
            answered_ms: ms(begun.elapsed()),
            shown_ms: None,
            painted: false,
            compiled,
            steps,
        },
    };
    with_home(home, |of| {
        if app == "home-desk" {
            of.desktop_pid = worker_pid;
            of.at_rest = None;
        }
        keep(&mut of.openings, KEPT_OPENINGS, pending);
    });
}

/// The page asks for a picture of the app that it knows as `name`. After it
/// showed something else for a while, the opening goes on where it stood: all of
/// Home's own work is in it, and the time in which nobody waited is not.
pub(crate) fn asked(home: &Path, name: &str) {
    until_shown(home, name, |pending| {
        let away = pending.asked.elapsed();
        if away >= LEFT {
            pending.begun += away;
        }
        pending.asked += away;
    });
}

/// The page received a picture of the app that it knows as `name`. Only the
/// first one after an opening counts, however long the page asked for it.
pub(crate) fn shown(home: &Path, name: &str) {
    until_shown(home, name, |pending| {
        pending.opening.shown_ms = Some(ms(pending.begun.elapsed()));
    });
}

/// The browser painted the first visible picture of the app that it knows as
/// `name`. Updates `shown_ms` once so Home's reading covers the painted frame.
pub(crate) fn painted(home: &Path, name: &str) {
    with_home(home, |of| {
        let newest = of
            .openings
            .iter_mut()
            .rev()
            .find(|opening| opening.names.iter().any(|known| known == name));
        if let Some(pending) = newest.filter(|one| !one.opening.painted) {
            pending.opening.painted = true;
            pending.opening.shown_ms = Some(ms(pending.begun.elapsed()));
        }
    });
}

/// The newest opening of the app, if no page has its first picture yet. That has
/// no end in time, so an app on screen is never one that was not opened.
fn until_shown(home: &Path, name: &str, then: impl FnOnce(&mut Pending)) {
    with_home(home, |of| {
        let newest = of
            .openings
            .iter_mut()
            .rev()
            .find(|opening| opening.names.iter().any(|known| known == name));
        if let Some(pending) = newest.filter(|one| one.opening.shown_ms.is_none()) {
            then(pending);
        }
    });
}

/// One file of a page was answered, with every check it needs.
pub(crate) fn page_file(home: &Path, took: Duration) {
    with_home(home, |of| {
        keep(&mut of.page_files, KEPT_PAGE_FILES, ms(took))
    });
}

/// How a limit stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Holds,
    /// It holds, with less than the wanted room.
    Tight,
    Lost,
    /// There is no reading, so nobody can say.
    Unread,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// The four limits, with separate usual and cold opening times.
    pub limit: String,
    /// What a person reads.
    pub title: String,
    pub unit: String,
    pub value: Option<f64>,
    pub most: f64,
    pub state: State,
    /// How many readings the value stands for.
    pub readings: usize,
}

fn row(
    (limit, title, unit): (&str, &str, &str),
    value: Option<f64>,
    most: u32,
    room_percent: u32,
    readings: usize,
) -> Row {
    let most = f64::from(most);
    // Zero is a reading that failed, never a program without memory.
    let value = value.filter(|value| value.is_finite() && *value > 0.0);
    let state = match value {
        None => State::Unread,
        Some(value) if value > most => State::Lost,
        Some(value) if value > most * (100.0 - f64::from(room_percent)) / 100.0 => State::Tight,
        Some(_) => State::Holds,
    };
    Row {
        limit: limit.into(),
        title: title.into(),
        unit: unit.into(),
        value: value.map(|value| (value * 100.0).round() / 100.0),
        most,
        state,
        readings,
    }
}

/// The median describes typical use. The cold-start limit uses the maximum.
fn middle(mut values: Vec<f64>) -> Option<f64> {
    values.retain(|value| value.is_finite());
    values.sort_by(f64::total_cmp);
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[n / 2]),
        n => Some((values[n / 2 - 1] + values[n / 2]) / 2.0),
    }
}

/// One day of one version, for comparing with what came before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Day {
    /// Days since 1970.
    pub day: u64,
    pub version: String,
    pub open_ms: Option<f64>,
    pub idle_mib: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    #[serde(default)]
    pub idle_now: bool,
    #[serde(default)]
    pub desktop_pid: Option<u32>,
    pub version: String,
    pub rows: Vec<Row>,
    /// The middle time of each step over the counted openings, longest first.
    pub steps: Vec<Step>,
    pub openings: Vec<Opening>,
    /// The middle and the slowest of the last page files, in milliseconds.
    pub page_file_ms: Option<(f64, f64)>,
    pub programs: Vec<Program>,
    pub start: Start,
    /// The last day of another version, when Home remembers one.
    pub before: Option<Day>,
}

impl Report {
    pub fn worst(&self) -> State {
        let has = |state| self.rows.iter().any(|row| row.state == state);
        [State::Lost, State::Unread, State::Tight]
            .into_iter()
            .find(|state| has(*state))
            .unwrap_or(State::Holds)
    }
}

/// The openings of sealed apps that were shown. The promise is about these.
fn counted(openings: &[Opening]) -> impl Iterator<Item = &Opening> {
    openings.iter().filter(|opening| opening.shown_ms.is_some())
}

/// The files of the largest installed sealed app, as they lie on the disk.
fn largest_package(home: &Path) -> Option<(f64, usize)> {
    let mut sizes = Vec::new();
    for entry in std::fs::read_dir(home.join("capsules")).ok()?.flatten() {
        let folder = entry.path();
        let name = entry.file_name();
        let manifest = name
            .to_str()
            .and_then(|name| crate::api::capsule_inventory::load_capsule_manifest(&folder, name));
        if manifest.is_some_and(|manifest| manifest.is_component_capsule()) {
            sizes.push(size_of(&folder, 0)? as f64 / MIB);
        }
    }
    let most = sizes.iter().copied().fold(0.0, f64::max);
    Some((most, sizes.len()))
}

fn size_of(folder: &Path, depth: usize) -> Option<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(folder).ok()? {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        total += if kind.is_dir() {
            (depth < 16).then(|| size_of(&entry.path(), depth + 1))??
        } else {
            entry.metadata().ok()?.len()
        };
    }
    Some(total)
}

/// Reads files and other processes, so it belongs on a blocking worker.
pub fn report(home: &Path) -> Report {
    report_on(home, scale::weigh(home).ok())
}

fn report_on(home: &Path, weight: Option<Weight>) -> Report {
    let (openings, files, at_rest, idle_now, desktop_pid, cold, helpers) = with_home(home, |of| {
        // Both desktops launch home-gui. Only a successful weighing can show
        // that the New Desktop worker has actually left Home.
        if let (Some(pid), Some(weight)) = (of.desktop_pid, &weight) {
            if !weight
                .programs
                .iter()
                .any(|program| program.pid == Some(pid))
            {
                of.desktop_pid = None;
                of.at_rest = None;
            }
        }
        let idle_now = weight.as_ref().is_some_and(|w| w.at_rest(of.desktop_pid));
        if idle_now {
            of.at_rest = weight.clone();
        }
        (
            of.openings
                .iter()
                .map(|pending| pending.opening.clone())
                .collect::<Vec<_>>(),
            of.page_files.iter().copied().collect::<Vec<_>>(),
            weight.as_ref().and(of.at_rest.clone()),
            idle_now,
            of.desktop_pid,
            of.openings
                .iter()
                .filter(|one| {
                    one.opening.painted
                        && one.opening.compiled == Some(true)
                        && one.opening.app != "home-desk"
                })
                .filter_map(|one| one.opening.shown_ms)
                .collect::<Vec<_>>(),
            weight.as_ref().map(|weight| of.helpers_of_apps(weight)),
        )
    });
    let limits = limits();
    let room = limits.room_percent;
    let shown = counted(&openings).filter_map(|opening| opening.shown_ms);
    let shown = shown.collect::<Vec<_>>();
    let opened = shown.len();
    let package = largest_package(home);
    let helpers = helpers.unwrap_or_default();
    let rows = vec![
        row(
            ("open", "Opening an app", "ms"),
            middle(shown),
            limits.first_app_open_ms,
            room,
            opened,
        ),
        row(
            ("helper", "The helper an app runs in", "MiB"),
            helpers.iter().max().map(|bytes| *bytes as f64 / MIB),
            limits.app_helper_memory_mib,
            room,
            helpers.len(),
        ),
        row(
            ("package", "The largest app", "MiB"),
            package.map(|(largest, _)| largest),
            limits.standard_app_package_mib,
            room,
            package.map_or(0, |(_, apps)| apps),
        ),
        row(
            ("idle", "Home without open apps", "MiB"),
            at_rest.as_ref().map(|weight| weight.total() as f64 / MIB),
            limits.home_idle_memory_mib,
            room,
            at_rest.as_ref().map_or(0, |weight| weight.programs.len()),
        ),
        row(
            ("cold", "Slowest cold start", "ms"),
            cold.iter().copied().reduce(f64::max),
            limits.first_app_open_ms,
            room,
            cold.len(),
        ),
    ];
    let slowest = files.iter().copied().fold(0.0, f64::max);
    Report {
        idle_now,
        desktop_pid,
        version: env!("ELASTOS_VERSION").into(),
        rows,
        steps: middle_steps(&openings),
        openings,
        page_file_ms: middle(files).map(|middle| (middle, slowest)),
        programs: weight.map(|weight| weight.programs).unwrap_or_default(),
        start: start_steps(),
        before: read_days(home)
            .into_iter()
            .rev()
            .find(|day| day.version != env!("ELASTOS_VERSION")),
    }
}

fn middle_steps(openings: &[Opening]) -> Vec<Step> {
    let mut names: Vec<&str> = Vec::new();
    for step in counted(openings).flat_map(|opening| &opening.steps) {
        if !names.contains(&step.name.as_str()) {
            names.push(&step.name);
        }
    }
    let of = |name: &str| {
        let times = counted(openings).map(|opening| {
            let same = opening.steps.iter().filter(|step| step.name == name);
            same.map(|step| step.ms).sum::<f64>()
        });
        middle(times.collect()).unwrap_or_default()
    };
    let mut steps: Vec<Step> = names
        .into_iter()
        .map(|name| Step {
            name: name.into(),
            ms: of(name),
        })
        .collect();
    steps.sort_by(|left, right| right.ms.total_cmp(&left.ms));
    steps
}

fn today() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs() / 86_400)
}

fn days_path(home: &Path) -> PathBuf {
    home.join("logs").join("speed.json")
}

/// A damaged or missing file only means that there is nothing to compare with.
fn read_days(home: &Path) -> Vec<Day> {
    let read = std::fs::read(days_path(home)).unwrap_or_default();
    serde_json::from_slice(&read).unwrap_or_default()
}

fn remember(home: &Path, mut day: Day) -> std::io::Result<()> {
    let mut days = read_days(home);
    let same = |old: &Day| (&old.day, &old.version) == (&day.day, &day.version);
    // An app that runs now does not take away what was read before it.
    let idle_mib = days
        .iter()
        .find(|old| same(old))
        .and_then(|old| old.idle_mib);
    days.retain(|old| !same(old));
    day.idle_mib = day.idle_mib.or(idle_mib);
    days.push(day);
    let old = days.len().saturating_sub(KEPT_DAYS);
    days.drain(..old);
    let path = days_path(home);
    // Only in a Home that is there: this can end after its folder was removed.
    match std::fs::create_dir(home.join("logs")) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let whole = path.with_extension("new");
    std::fs::write(&whole, serde_json::to_vec(&days)?)?;
    std::fs::rename(whole, path)
}

/// The limits that were not lost at the last look and are now.
fn newly_lost(home: &Path, rows: &[Row]) -> Vec<Row> {
    with_home(home, |of| {
        let mut news = Vec::new();
        for name in ["open", "cold", "helper", "package", "idle"] {
            let Some(row) = rows.iter().find(|row| row.limit == name) else {
                continue;
            };
            let told = of.told.contains(&name);
            match row.state {
                State::Lost if !told => {
                    of.told.push(name);
                    news.push(row.clone());
                }
                State::Holds | State::Tight if told => of.told.retain(|old| *old != name),
                _ => {}
            }
        }
        news
    })
}

/// One look of a running Home at itself.
fn look(home: &Path, weight: Option<Weight>) {
    let report = report_on(home, weight);
    for row in newly_lost(home, &report.rows) {
        tracing::warn!(
            limit = %row.limit,
            value = row.value.unwrap_or_default(),
            most = row.most,
            unit = %row.unit,
            "Home no longer holds one of its limits. `elastos speed` shows the parts"
        );
    }
    // The day keeps only what was read on it.
    let day = today();
    let open_ms = with_home(home, |of| {
        let openings = of.openings.iter().filter(|one| one.day == day);
        middle(openings.filter_map(|one| one.opening.shown_ms).collect())
    });
    let idle = report.rows.iter().find(|row| row.limit == "idle");
    let idle_mib = idle.and_then(|row| row.value).filter(|_| report.idle_now);
    if open_ms.is_none() && idle_mib.is_none() {
        return;
    }
    let day = Day {
        day,
        version: report.version,
        open_ms,
        idle_mib,
    };
    if let Err(error) = remember(home, day) {
        tracing::debug!(%error, "today's speed was not kept");
    }
}

/// Home is about to start an app, and its app Runtime runs. An app can go on
/// running until Home stops, so before the first one Home looks at itself while
/// it is still at rest. The start does not wait for that.
pub(crate) fn before_an_app(home: &Path) {
    let of = home.to_path_buf();
    before_an_app_weighing(home, move || scale::weigh(&of).ok());
}

fn before_an_app_weighing(
    home: &Path,
    weigh: impl FnOnce() -> Option<Weight> + Send + 'static,
) -> Option<tokio::task::JoinHandle<()>> {
    let first = with_home(home, |of| {
        !std::mem::replace(&mut of.had_an_app, true) && of.at_rest.is_none()
    });
    let home = home.to_path_buf();
    first.then(|| tokio::task::spawn_blocking(move || look(&home, weigh())))
}

/// Looks now and then for as long as the returned task lives.
pub(crate) fn watch(home: &Path) -> tokio::task::JoinHandle<()> {
    let home = home.to_path_buf();
    tokio::spawn(async move {
        let mut turn = tokio::time::interval(WATCH);
        turn.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        turn.tick().await; // the first one is at once, when Home is still starting
        loop {
            turn.tick().await;
            let home = home.clone();
            let _ =
                tokio::task::spawn_blocking(move || look(&home, scale::weigh(&home).ok())).await;
        }
    })
}

/// `elastos speed`: what a person reads. The exit code says it to a script: 0
/// when every limit holds, 1 when one is lost, 2 when one could not be read.
pub fn told(report: &Report) -> (String, i32) {
    use std::fmt::Write as _;
    let mut out = format!(
        "Speed and memory of this Home, version {}\n\n",
        report.version
    );
    for row in &report.rows {
        let state = match row.state {
            State::Holds => "holds",
            State::Tight => "holds, with little room",
            State::Lost => "LOST",
            State::Unread if row.limit == "open" => "not read yet: open an app, then ask again",
            State::Unread if row.limit == "cold" => {
                "not read yet: no cold app start since Home started"
            }
            State::Unread if row.limit == "helper" => "not read: no app is open",
            // The programs were weighed, so only an app is in the way.
            State::Unread if row.limit == "idle" && !report.programs.is_empty() => {
                "not read yet: an app is running"
            }
            State::Unread => "could not be read",
        };
        let value = match row.value {
            None => "-".into(),
            Some(value) if value < 10.0 => format!("{value:.1} {}", row.unit),
            Some(value) => format!("{value:.0} {}", row.unit),
        };
        let most = format!("at most {} {}", row.most, row.unit);
        let _ = writeln!(out, "  {:<27}{value:>12}   {most:<16}{state}", row.title);
    }
    if !report.steps.is_empty() {
        out.push_str("\nWhere an opening spends its time:\n");
        for step in report.steps.iter().take(6) {
            let _ = writeln!(out, "  {:<27}{:>9.0} ms", step.name, step.ms);
        }
    }
    if let Some(ready) = report.start.ready_ms {
        let _ = writeln!(
            out,
            "\nHome's pages were ready {ready:.0} ms after their start"
        );
        let mut longest = report.start.steps.clone();
        longest.sort_by(|left, right| right.ms.total_cmp(&left.ms));
        for step in longest.iter().take(4) {
            let _ = writeln!(out, "  {:<27}{:>9.0} ms", step.name, step.ms);
        }
    }
    if let Some((middle, slowest)) = report.page_file_ms {
        let _ = writeln!(
            out,
            "\nA file of a page: {middle:.0} ms, the slowest {slowest:.0} ms"
        );
    }
    if !report.programs.is_empty() {
        out.push_str("\nThe largest programs:\n");
        for program in report.programs.iter().take(6) {
            let held = program.bytes as f64 / MIB;
            let _ = writeln!(out, "  {:<27}{held:>8.0} MiB", program.name);
        }
    }
    if let Some(before) = &report.before {
        let open = before
            .open_ms
            .map(|ms| format!("an app opened in {ms:.0} ms"));
        let idle = before
            .idle_mib
            .map(|mib| format!("Home needed {mib:.0} MiB"));
        let both = open.into_iter().chain(idle).collect::<Vec<_>>();
        let when = match today().saturating_sub(before.day) {
            0 => "today".into(),
            1 => "yesterday".into(),
            days => format!("{days} days ago"),
        };
        let _ = writeln!(
            out,
            "\nWith version {}, {when}: {}",
            before.version,
            both.join(", ")
        );
    }
    let code = match report.worst() {
        State::Lost => 1,
        State::Unread => 2,
        State::Tight | State::Holds => 0,
    };
    (out, code)
}

/// Ask the running Home, because only it knows how its apps opened.
pub async fn ask(home: &Path) -> anyhow::Result<Report> {
    let coords = crate::runtime_control::running_home(home)
        .await
        .ok_or_else(|| {
            anyhow::anyhow!("Home is not running. Start it, open an app, and ask again")
        })?;
    let token = crate::runtime_control::attach_shell_to_runtime(&coords).await?;
    let base = crate::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url)?;
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let answer = client
        .get(base.join("/api/speed")?)
        .bearer_auth(token)
        .send()
        .await?;
    anyhow::ensure!(
        answer.status() != reqwest::StatusCode::NOT_FOUND,
        "This Home does not time itself: an older version started it, or it runs without its \
         pages. Stop it, start it with `elastos home`, open an app, and ask again"
    );
    Ok(answer.error_for_status()?.json().await?)
}

/// `GET /api/speed` on Home's own loopback listener, behind its shell token.
pub(crate) fn router(home: &Path) -> axum::Router {
    let home = home.to_path_buf();
    axum::Router::new().route(
        "/api/speed",
        axum::routing::get(move || {
            let home = home.clone();
            async move {
                tokio::task::spawn_blocking(move || report(&home))
                    .await
                    .map(axum::Json)
                    .map_err(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            }
        }),
    )
}

#[cfg(test)]
pub(crate) mod tests;
