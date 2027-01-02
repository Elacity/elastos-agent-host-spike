//! The one place that decides: it holds what is true about Home on this
//! computer, takes what the person presses, and shows the result to the sign
//! in the menu bar or tray and to the page.

use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::install::{self, Step};
use crate::place::{installation, Installation, Place, HOME_URL};
use crate::process::{self, Running};
use crate::words::{self, Phase, Trouble};
use crate::{remove, system};

/// What a person presses, in the menu, on the page or on the icon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The icon was opened: Home itself, or the page where something is to do.
    Open,
    /// This program's own page, whatever Home does.
    Page,
    Start,
    Stop,
    StartWithComputer(bool),
    Install {
        start_with: bool,
    },
    /// Shows the question. Nothing is removed by this.
    AskRemove,
    Remove {
        everything: bool,
    },
    ShowLog,
    Quit,
}

pub enum Event {
    Ask(Ask),
    Step(Step, u64, u64),
    Installed(Result<(), Trouble>, bool),
    Stopped(Option<Child>, Result<(), String>),
    Removed(Option<Child>, Result<Vec<String>, Trouble>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct View {
    pub phase: Phase,
    pub title: String,
    pub text: String,
    /// The version that is installed.
    pub version: String,
    pub start_with: bool,
    /// The requested setting for an installation retry, separate from the tray.
    pub install_start: Option<bool>,
    pub start_failed: bool,
    /// The step of an installation, of four, and how far it is.
    pub step: u8,
    pub have: u64,
    pub all: u64,
    /// What "Try again" asks for, and whether the log holds an exact reason.
    pub again: &'static str,
    pub exact: bool,
    pub removal_paused: bool,
    #[serde(skip)]
    pub running_during_trouble: bool,
    /// Things that stay to be done by hand after Home was removed.
    pub left: Vec<String>,
    pub home: &'static str,
    pub system: &'static str,
}

impl View {
    pub fn new() -> Self {
        let [title, text] = words::of_phase(Phase::New).map(str::to_owned);
        Self {
            phase: Phase::New,
            title,
            text,
            version: String::new(),
            start_with: false,
            install_start: None,
            start_failed: false,
            step: 0,
            have: 0,
            all: 0,
            again: "",
            exact: false,
            removal_paused: false,
            running_during_trouble: false,
            left: Vec::new(),
            home: HOME_URL,
            system: if cfg!(target_os = "macos") {
                "mac"
            } else {
                "linux"
            },
        }
    }
}

impl Default for View {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Default)]
struct Shown {
    view: View,
    count: u64,
    /// Running is acknowledged by the page opening Home. Other views count on delivery.
    told: u64,
}

/// What is shown now, for everybody who shows it.
#[derive(Clone, Default)]
pub struct Board(Arc<(Mutex<Shown>, Condvar)>);

impl Board {
    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.0 .0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn now(&self) -> (View, u64) {
        let shown = self.shown();
        (shown.view.clone(), shown.count)
    }

    pub fn show(&self, view: View) {
        let mut shown = self.shown();
        if shown.view != view || shown.count == 0 {
            shown.view = view;
            shown.count += 1;
            self.0 .1.notify_all();
        }
    }

    /// The first view after `seen`, or the same one after `time`.
    pub fn after(&self, seen: u64, time: Duration) -> (View, u64) {
        let shown = self.shown();
        let (shown, _) = self
            .0
             .1
            .wait_timeout_while(shown, time, |shown| shown.count <= seen)
            .unwrap_or_else(|error| error.into_inner());
        (shown.view.clone(), shown.count)
    }

    pub fn told(&self, count: u64) {
        let mut shown = self.shown();
        shown.told = shown.told.max(count);
    }

    pub(super) fn everything_told(&self) -> bool {
        let shown = self.shown();
        shown.told >= shown.count
    }
}

/// How this program ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Quit,
    /// Home goes on; the program at this new place takes over.
    HandOver(std::path::PathBuf),
}

const TICK: Duration = Duration::from_secs(2);
const QUICK: Duration = Duration::from_millis(250);
/// Between two full checks of a Home that has not changed its record.
const FULL_LOOK: Duration = Duration::from_secs(60);
/// A page that nobody looks at must not hold this program back.
const LAST_LOOK: Duration = Duration::from_secs(30);
/// Home starts again by itself this many times within ten minutes.
const AGAIN: usize = 2;
const AGAIN_WITHIN: Duration = Duration::from_secs(600);

pub struct Engine {
    pub place: Place,
    pub board: Board,
    pub events: Sender<Event>,
    /// Opens an address, or this program's own page at a name.
    pub open: Box<dyn Fn(Address) + Send>,
    pub first: Option<Ask>,
    pub state: State,
}

pub enum Address<'a> {
    Home,
    Own(&'a str),
    Log,
    /// Nothing: this program ends now, and its page with it.
    Closed,
    /// Nothing: this program was asked to end and stays, because Home did not
    /// stop or was not removed.
    Stays,
}

#[derive(Default)]
pub struct State {
    child: Option<Child>,
    taking_over: bool,
    inherited: Option<process::Seen>,
    log_from: u64,
    /// Home has shown its page since the last start.
    was_open: bool,
    start_failed: bool,
    reported_start: Option<bool>,
    install_start: Option<bool>,
    open_when_running: bool,
    crashes: Vec<Instant>,
    trouble: Option<Trouble>,
    /// A longer piece of work has the word until it reports back.
    busy: Option<Phase>,
    step: Option<(Step, u64, u64)>,
    left: Option<Vec<String>>,
    data_gone: bool,
    quitting: bool,
    /// How this program leaves once the page was told, and since when it waits.
    leaving: Option<(End, Option<Instant>)>,
    seen: Option<(std::fs::Metadata, Running, Instant)>,
}

impl State {
    /// Only a handover adopts the controller of an already running Home.
    pub fn taking_over() -> Self {
        Self {
            taking_over: true,
            ..Self::default()
        }
    }
}

impl Engine {
    pub fn run(mut self, events: Receiver<Event>) -> End {
        if let Some(first) = self.first.take() {
            self.asked(first);
        }
        loop {
            self.look();
            if let Some(end) = self.end() {
                (self.open)(Address::Closed);
                return end;
            }
            let phase = self.board.now().0.phase;
            let quick = !matches!(phase, Phase::Running | Phase::Stopped | Phase::New)
                || self.state.leaving.is_some();
            match events.recv_timeout(if quick { QUICK } else { TICK }) {
                Ok(event) => self.take(event),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return End::Quit,
            }
            while let Ok(event) = events.try_recv() {
                self.take(event);
            }
        }
    }

    fn end(&mut self) -> Option<End> {
        let told = self.board.everything_told();
        let phase = self.board.now().0.phase;
        let state = &mut self.state;
        // An installation can be cut off: its writer takes back a half step.
        if state.quitting && matches!(state.busy, None | Some(Phase::Installing)) {
            return Some(End::Quit);
        }
        let (_, since) = state.leaving.as_mut()?;
        if !matches!(phase, Phase::Running | Phase::Removed)
            || (phase == Phase::Running && state.start_failed)
        {
            *since = None;
            return None;
        }
        let since = *since.get_or_insert_with(Instant::now);
        if !told && since.elapsed() < LAST_LOOK {
            return None;
        }
        Some(state.leaving.take()?.0)
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Ask(ask) => self.asked(ask),
            Event::Step(step, have, all) => self.state.step = Some((step, have, all)),
            Event::Installed(done, start_with) => {
                self.state.busy = None;
                self.state.step = None;
                match done {
                    Ok(()) if self.state.quitting => {}
                    Ok(()) => self.installed(start_with),
                    Err(trouble) => self.trouble(trouble),
                }
            }
            Event::Stopped(child, done) => {
                self.state.busy = None;
                self.state.child = child;
                if let Err(why) = done {
                    self.stays(Trouble::NotStopped(why));
                }
            }
            Event::Removed(child, done) => {
                self.state.busy = None;
                self.state.child = child;
                // A cleanup retry can ask to keep a folder that was already deleted.
                self.state.data_gone = std::fs::symlink_metadata(&self.place.data)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                match done {
                    Ok(left) => {
                        self.state.left = Some(left);
                        self.state.leaving = Some((End::Quit, None));
                    }
                    Err(Trouble::NotRemoved(why)) if self.state.data_gone => {
                        self.stays(Trouble::FolderGone(why));
                    }
                    Err(trouble) => self.stays(trouble),
                }
            }
        }
    }

    /// Home may still be there, so this program stays with it and says why.
    fn stays(&mut self, trouble: Trouble) {
        if std::mem::take(&mut self.state.quitting) {
            (self.open)(Address::Stays);
        }
        self.trouble(trouble);
    }

    fn trouble(&mut self, trouble: Trouble) {
        if !trouble.exact().is_empty() {
            if let Ok(mut log) = install::log(&self.place) {
                use std::io::Write;
                let _ = writeln!(log, "{}: {}", trouble.words()[0], trouble.exact());
            }
        }
        self.state.trouble = Some(trouble);
    }

    fn asked(&mut self, ask: Ask) {
        // Nothing is pressed twice, and a removed Home takes no more orders.
        let busy = self.state.busy.is_some() || self.state.left.is_some();
        match ask {
            Ask::Page => (self.open)(Address::Own("")),
            Ask::ShowLog => (self.open)(Address::Log),
            Ask::Quit if busy => self.state.quitting = true,
            _ if busy => (self.open)(Address::Own("")),
            Ask::Open => match installation(&self.place) {
                Installation::Ready { .. } if self.at_home() => {
                    self.state.trouble = None;
                    if self.find().is_some_and(|found| found.open) {
                        // Only opening a running Home accepts the current startup setting.
                        self.state.start_failed = false;
                        (self.open)(Address::Home);
                    } else {
                        self.start(true);
                    }
                }
                _ => (self.open)(Address::Own("")),
            },
            Ask::Start => match installation(&self.place) {
                Installation::Ready { .. } if system::settled(&self.place) => self.start(false),
                Installation::Ready { .. } => (self.open)(Address::Own("")),
                Installation::Managed => self.trouble(Trouble::Managed),
                Installation::None | Installation::Unfinished => {}
            },
            // What starts with the computer has to be there tomorrow.
            Ask::StartWithComputer(true) if !system::settled(&self.place) => {
                (self.open)(Address::Own(""));
            }
            Ask::StartWithComputer(on) => self.set_startup(on),
            Ask::AskRemove => (self.open)(Address::Own("#remove")),
            Ask::Stop => self.stop(),
            Ask::Quit => {
                self.state.quitting = true;
                self.stop();
            }
            Ask::Install { start_with } => self.install(start_with),
            Ask::Remove { everything } => self.remove(everything),
        }
    }

    /// A refused removal can leave Home running, including after handover.
    fn removal_paused(&self, running: bool) -> bool {
        matches!(self.state.trouble, Some(Trouble::RemovalPaused(_)))
            || (running && matches!(self.state.trouble, Some(Trouble::NotRemoved(_))))
    }

    /// A download beside an installed Home asks first, like every installation.
    fn at_home(&mut self) -> bool {
        system::settled(&self.place)
            && (self.state.trouble.is_none() || {
                let running = self.state.child.is_some() || self.find().is_some();
                self.removal_paused(running)
            })
    }

    fn set_startup(&mut self, on: bool) {
        self.state.start_failed = match system::start_with_computer(&self.place, on) {
            Ok(()) => system::starts_with_computer(&self.place) != on,
            Err(error) => {
                eprintln!("start with the computer: {error}");
                true
            }
        };
    }

    fn install(&mut self, start_with: bool) {
        self.state.install_start = Some(start_with);
        let ready = matches!(installation(&self.place), Installation::Ready { .. });
        if ready && system::settled(&self.place) {
            return self.start(false);
        }
        self.state.trouble = None;
        let maker = match install::maker(&self.place) {
            Ok(maker) => maker,
            Err(trouble) => return self.trouble(trouble),
        };
        if ready {
            return self.installed(start_with);
        }
        self.state.busy = Some(Phase::Installing);
        self.state.step = Some((Step::Check, 0, 0));
        let (place, events) = (self.place.clone(), self.events.clone());
        std::thread::spawn(move || {
            let done = install::install(&place, &maker, &mut |step, have, all| {
                let _ = events.send(Event::Step(step, have, all));
            });
            let _ = events.send(Event::Installed(done, start_with));
        });
    }

    /// Only a complete Home gets an icon. A failed placement can be retried
    /// without downloading Home or repeating setup.
    fn installed(&mut self, start_with: bool) {
        let exe = match system::settle(&self.place) {
            Ok(exe) => exe,
            Err(why) => return self.trouble(Trouble::NotSettled(why)),
        };
        if exe != self.place.exe {
            self.place.exe = exe.clone();
            self.state.leaving = Some((End::HandOver(exe), None));
        }
        self.set_startup(start_with);
        self.start(false);
    }

    fn stop(&mut self) {
        self.state.inherited = None;
        self.state.trouble = None;
        self.state.open_when_running = false;
        self.state.crashes.clear();
        if self.state.child.is_none() && self.find().is_none() {
            return;
        }
        self.state.busy = Some(Phase::Stopping);
        let (place, events) = (self.place.clone(), self.events.clone());
        let mut child = self.state.child.take();
        std::thread::spawn(move || {
            let done = stop(&place, &mut child);
            let _ = events.send(Event::Stopped(child, done));
        });
    }

    fn remove(&mut self, everything: bool) {
        self.state.inherited = None;
        self.state.trouble = None;
        self.state.open_when_running = false;
        self.state.busy = Some(Phase::Removing);
        let (place, events) = (self.place.clone(), self.events.clone());
        let mut child = self.state.child.take();
        std::thread::spawn(move || {
            let done = remove::with_stop(&place, everything, || {
                stop(&place, &mut child)?;
                process::stop(&place, &mut || collect(&mut child))
            });
            let _ = events.send(Event::Removed(child, done));
        });
    }

    fn start(&mut self, open: bool) {
        self.state.trouble = None;
        self.state.open_when_running |= open;
        if self.state.child.is_some() {
            return;
        }
        let taking_over = std::mem::take(&mut self.state.taking_over);
        if let Some(found) = self.find() {
            if taking_over {
                self.state.inherited = found.controller;
            }
            return;
        }
        self.state.inherited = None;
        match self.spawn() {
            Ok(child) => {
                self.state.child = Some(child);
                self.state.was_open = false;
            }
            Err(error) => self.trouble(Trouble::NotStarted(error.to_string())),
        }
    }

    fn spawn(&mut self) -> std::io::Result<Child> {
        use std::os::unix::process::CommandExt;
        let program = self.place.program();
        let command = |words: &[&str]| {
            let mut command = Command::new(&program);
            command
                .args(words)
                .env("HOME", &self.place.home)
                .current_dir(&self.place.home)
                .stdin(Stdio::null());
            command
        };
        let log = install::log(&self.place)?;
        self.state.log_from = log.metadata()?.len();
        // As docs/INSTALL.md asks of every app that starts Home. A Home from
        // before this option opens its page by itself.
        let asked = system::spawn_fresh(
            command(&["home", "--browser", "--no-open", "--help"])
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )?
        .wait()?;
        let words: &[&str] = if asked.code() == Some(2) {
            self.state.open_when_running = false;
            &["home", "--browser"]
        } else {
            &["home", "--browser", "--no-open"]
        };
        // A group of its own: Home outlives this program if that ends badly,
        // and the next start of this program finds it again.
        system::spawn_fresh(
            command(words)
                .stdout(log.try_clone()?)
                .stderr(log)
                .process_group(0),
        )
    }

    /// The running Home. The full check runs only when its record changed.
    fn find(&mut self) -> Option<Running> {
        use std::os::unix::fs::MetadataExt;
        let record = self.place.data.join("gateway-runtime-coords.json");
        let now = std::fs::symlink_metadata(record).ok();
        if let (Some(now), Some((then, found, since))) = (&now, &self.state.seen) {
            let same = (now.ino(), now.mtime(), now.mtime_nsec())
                == (then.ino(), then.mtime(), then.mtime_nsec());
            let fresh = same && found.open && since.elapsed() < FULL_LOOK;
            if fresh && found.home.as_ref().is_some_and(process::there) {
                return Some(found.clone());
            }
        }
        let mut found = process::running(&self.place);
        // The same Home that was open is slow now. It does not start again.
        if let (Some(found), Some((_, before, _))) = (&mut found, &self.state.seen) {
            found.open |= before.open && found.home == before.home;
        }
        self.state.seen = now
            .zip(found.clone())
            .map(|(now, found)| (now, found, Instant::now()));
        found
    }

    /// The new version while Home's updater works, as its own status says.
    fn updating(&self) -> Option<String> {
        let (status, _) = process::updater(&self.place)?;
        let at_work = ["staging", "downloading", "verifying", "restarting"];
        at_work.contains(&status["phase"].as_str()?).then(|| {
            status["new_version"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
    }

    /// Our own start of Home has ended without being asked to.
    fn child_ended(&mut self) {
        let Some(child) = &mut self.state.child else {
            return;
        };
        let Ok(Some(status)) = child.try_wait() else {
            return;
        };
        self.state.child = None;
        // Somebody stopped it in good order, for example at a prompt.
        if status.success() {
            return;
        }
        let said = install::last_error(&self.place, self.state.log_from)
            .unwrap_or_else(|| status.to_string());
        if !self.state.was_open {
            return self.trouble(Trouble::from_start(said));
        }
        self.restart(said);
    }

    fn restart(&mut self, said: String) {
        self.state
            .crashes
            .retain(|then| then.elapsed() < AGAIN_WITHIN);
        self.state.crashes.push(Instant::now());
        if self.state.crashes.len() > AGAIN {
            return self.trouble(Trouble::StoppedAgain(said));
        }
        self.start(false);
    }

    /// Looks at this computer and shows what is true now.
    fn look(&mut self) {
        let installed = installation(&self.place);
        let settled = system::settled(&self.place);
        let mut view = View::new();
        let phase = if self.state.left.is_some() {
            Phase::Removed
        } else if let Some(busy) = self.state.busy {
            busy
        } else {
            self.child_ended();
            let mut running = self.find();
            if running.is_none() {
                if let Some(controller) = self.state.inherited.take() {
                    if settled
                        && matches!(installed, Installation::Ready { .. })
                        && process::ended_badly(&self.place, &controller)
                    {
                        self.restart(format!("controller {} ended", controller.pid));
                        running = self.find();
                    }
                }
            }
            match (&installed, &running) {
                _ if self.state.trouble.is_some() => {
                    view.running_during_trouble = running.is_some() || self.state.child.is_some();
                    Phase::Trouble
                }
                (Installation::None | Installation::Unfinished, _) => Phase::New,
                (Installation::Ready { .. }, _) if !settled => Phase::New,
                (_, Some(found)) if found.open => {
                    self.state.was_open = true;
                    if std::mem::take(&mut self.state.open_when_running) {
                        (self.open)(Address::Home);
                    }
                    Phase::Running
                }
                (_, Some(_)) => Phase::Starting,
                _ if self.state.child.is_some() => Phase::Starting,
                (Installation::Managed, _) => {
                    self.state.trouble = Some(Trouble::Managed);
                    Phase::Trouble
                }
                _ => Phase::Stopped,
            }
        };
        let running = matches!(phase, Phase::Running | Phase::Starting);
        let new_version = self.updating().filter(|_| running);
        let phase = if new_version.is_some() {
            Phase::Updating
        } else {
            phase
        };
        let ready = matches!(installed, Installation::Ready { .. });
        let [title, text] = match &self.state.trouble {
            Some(trouble) if phase == Phase::Trouble => {
                view.again = trouble.again(ready && settled);
                view.removal_paused =
                    ready && settled && self.removal_paused(view.running_during_trouble);
                let paused = matches!(trouble, Trouble::RemovalPaused(_));
                view.exact = !trouble.exact().is_empty() && (!view.removal_paused || !paused);
                trouble.words()
            }
            _ if phase == Phase::New && ready => words::HERE_ALREADY,
            _ => words::of_phase(phase),
        };
        view.title = title.into();
        view.text = text.into();
        view.phase = phase;
        view.start_with = system::starts_with_computer(&self.place);
        if view.again == "install" {
            view.install_start = self.state.install_start;
        }
        if ready && settled && matches!(phase, Phase::Starting | Phase::Running | Phase::Stopped) {
            // Share only the setting read back from the computer. Home may already be running.
            if self.state.reported_start != Some(view.start_with) {
                let value: &[u8] = if view.start_with { b"on" } else { b"off" };
                if crate::place::write_whole(&self.place.own.join("startup"), value, 0o600).is_ok()
                {
                    self.state.reported_start = Some(view.start_with);
                }
            }
            view.start_failed = self.state.start_failed;
            if view.start_failed && phase != Phase::Starting {
                view.text =
                    "Home could not save the startup setting. Check the switch and try again."
                        .into();
            }
        }
        if let Installation::Ready { version } = installed {
            view.version = version;
        }
        if phase == Phase::Starting && !self.state.crashes.is_empty() {
            view.title = words::AGAIN.into();
        }
        if let (Phase::Installing, Some((step, have, all))) = (phase, self.state.step) {
            view.text = words::of_step(step).into();
            (view.step, view.have, view.all) = (step as u8 + 1, have, all);
        }
        if let (Phase::Removed, Some(left)) = (phase, &self.state.left) {
            let end = if self.state.data_gone {
                words::ALL_GONE
            } else {
                words::MINE_STAYS
            };
            view.text = end.into();
            view.left = left.clone();
        }
        self.board.show(view);
    }
}

fn collect(child: &mut Option<Child>) {
    if child
        .as_mut()
        .is_some_and(|child| !matches!(child.try_wait(), Ok(None)))
    {
        *child = None;
    }
}

/// Stops Home, also one that has not said yet that it runs.
fn stop(place: &Place, child: &mut Option<Child>) -> Result<(), String> {
    process::stop(place, &mut || collect(child))?;
    // Our own child needs no other proof: its number stays taken until its end
    // was collected here.
    let ours = child
        .as_ref()
        .and_then(|child| process::look(i32::try_from(child.id()).ok()?));
    if let Some(seen) = ours {
        process::end(&seen, &mut || collect(child))?;
        process::stop(place, &mut || collect(child))?;
    }
    collect(child);
    match child {
        None => Ok(()),
        Some(child) => Err(format!("program {} is still there", child.id())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::a_release;
    use crate::place::write_whole;
    use crate::process::tests::{fake_home, said, wait_for};
    use std::path::Path;
    use std::sync::mpsc::channel;
    use std::thread::JoinHandle;

    /// The engine at work, with everything it opens written down.
    struct Icon {
        board: Board,
        events: Sender<Event>,
        opened: Arc<Mutex<Vec<String>>>,
        end: JoinHandle<End>,
    }

    fn icon(place: &Place, first: Option<Ask>) -> Icon {
        icon_with_state(place, first, State::default())
    }

    fn icon_with_state(place: &Place, first: Option<Ask>, state: State) -> Icon {
        let (events, taken) = channel();
        let (board, opened) = (Board::default(), Arc::new(Mutex::new(Vec::new())));
        let list = opened.clone();
        let engine = Engine {
            place: place.clone(),
            board: board.clone(),
            events: events.clone(),
            first,
            state,
            open: Box::new(move |address| {
                list.lock().unwrap().push(match address {
                    Address::Home => "home".into(),
                    Address::Own(name) => format!("page{name}"),
                    Address::Log => "log".into(),
                    Address::Closed => "closed".into(),
                    Address::Stays => "stays".into(),
                });
            }),
        };
        let end = std::thread::spawn(move || engine.run(taken));
        Icon {
            board,
            events,
            opened,
            end,
        }
    }

    impl Icon {
        fn ask(&self, ask: Ask) {
            self.events.send(Event::Ask(ask)).unwrap();
        }

        #[track_caller]
        fn until(&self, phase: Phase) -> View {
            wait_for(|| Some(self.board.now().0).filter(|view| view.phase == phase))
        }

        fn quit(self) -> End {
            self.ask(Ask::Quit);
            self.end.join().unwrap()
        }

        fn opened(&self) -> Vec<String> {
            self.opened.lock().unwrap().clone()
        }
    }

    fn started(place: &Place) -> usize {
        said(place)
            .iter()
            .filter(|line| line.starts_with("home --browser"))
            .count()
    }

    #[test]
    fn home_starts_opens_stops_and_ends_with_the_icon() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let icon = icon(&place, Some(Ask::Open));
        icon.until(Phase::Running);
        assert_eq!(icon.opened(), ["home"]);
        // Again on the icon: the page of the Home that runs, and no second Home.
        icon.ask(Ask::Open);
        wait_for(|| (icon.opened().len() == 2).then_some(()));
        icon.ask(Ask::Stop);
        icon.until(Phase::Stopped);
        assert_eq!(process::running(&place), None);
        assert_eq!(said(&place).last().unwrap(), "controller ended");
        icon.ask(Ask::Start);
        icon.until(Phase::Running);
        assert_eq!(
            icon.opened(),
            ["home", "home"],
            "a quiet start opened a page"
        );
        assert_eq!(icon.quit(), End::Quit);
        assert_eq!(process::running(&place), None);
        assert_eq!(started(&place), 2);
        let ends = said(&place)
            .iter()
            .filter(|line| *line == "controller ended")
            .count();
        assert_eq!(ends, 2);
    }

    #[test]
    fn whoever_asked_the_icon_to_end_hears_that_it_stays() {
        use crate::menu::{items, number, pressed, Item};

        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let icon = icon(&place, Some(Ask::Start));
        icon.until(Phase::Running);
        // Another program starts Home again each time that it stops.
        let again = place.data.join("again");
        std::fs::write(&again, "").unwrap();
        // Nobody waits for the end of the icon here, so nobody is told.
        icon.ask(Ask::Stop);
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.title, "Home did not stop");
        assert!(view.running_during_trouble && !view.removal_paused);
        assert_eq!(pressed(&view, number(&Ask::Start)), None);
        for (name, ask) in [("Stop Home", Ask::Stop), ("Stop Home and quit", Ask::Quit)] {
            assert!(items(&view).contains(&Item::Does {
                name,
                ask,
                on: None,
            }));
        }
        assert_eq!(icon.opened(), [""; 0]);
        icon.ask(Ask::Quit);
        wait_for(|| (icon.opened() == ["stays"]).then_some(()));
        assert_eq!(icon.until(Phase::Trouble).title, "Home did not stop");
        std::fs::remove_file(&again).unwrap();
        let opened = icon.opened.clone();
        assert_eq!(icon.quit(), End::Quit);
        assert_eq!(*opened.lock().unwrap(), ["stays", "closed"]);
        assert_eq!(process::running(&place), None);
    }

    #[test]
    fn an_icon_that_was_asked_to_end_during_a_removal_stays_with_a_home_that_stays() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let icon = icon(&place, Some(Ask::Start));
        icon.until(Phase::Running);
        let again = place.data.join("again");
        std::fs::write(&again, "").unwrap();
        icon.ask(Ask::Remove { everything: false });
        icon.ask(Ask::Quit);
        let first = wait_for(|| icon.opened().first().cloned());
        std::fs::remove_file(&again).unwrap();
        assert_eq!(first, "stays", "the icon left a Home behind");
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.title, "Home was not removed completely");
        assert!(place.program().exists());
        let opened = icon.opened.clone();
        assert_eq!(icon.quit(), End::Quit);
        assert_eq!(*opened.lock().unwrap(), ["stays", "closed"]);
        assert_eq!(process::running(&place), None);
    }

    #[test]
    fn home_outlives_an_icon_that_ends_badly_and_the_next_one_finds_it() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        // Home was started with its command, or by an icon that is gone now.
        let mut other = process::tests::start(&place);
        wait_for(|| process::running(&place));
        let icon = icon(&place, Some(Ask::Start));
        icon.until(Phase::Running);
        assert_eq!(started(&place), 1);
        icon.ask(Ask::Stop);
        // The test itself is the parent and has to collect the end.
        let stopped = std::thread::spawn(move || other.wait().unwrap());
        icon.until(Phase::Stopped);
        assert!(stopped.join().unwrap().success());
        assert_eq!(said(&place).last().unwrap(), "controller ended");
        icon.quit();
    }

    #[test]
    fn the_installed_icon_counts_the_first_crash_after_handover() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let mut original = Some(process::tests::start(&place));
        wait_for(|| process::running(&place).filter(|found| found.open));
        let icon = icon_with_state(&place, Some(Ask::Start), State::taking_over());
        let slow = place.data.join("slow");
        for count in 1..=AGAIN + 1 {
            icon.until(Phase::Running);
            assert_eq!(started(&place), count);
            std::fs::write(&slow, "").unwrap();
            std::fs::write(place.data.join("crash"), "").unwrap();
            if let Some(mut first) = original.take() {
                assert!(!first.wait().unwrap().success());
            }
            if count <= AGAIN {
                assert_eq!(icon.until(Phase::Starting).title, words::AGAIN);
            }
            std::fs::remove_file(&slow).unwrap();
        }
        assert!(icon.until(Phase::Trouble).title.contains("more than once"));
        assert_eq!(started(&place), AGAIN + 1);
        icon.quit();
    }

    #[test]
    fn an_open_home_that_answers_too_late_once_is_still_open() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let mut home = process::tests::start(&place);
        let mut engine = Engine {
            place: place.clone(),
            board: Board::default(),
            events: channel().0,
            open: Box::new(|_| {}),
            first: None,
            state: State::default(),
        };
        // A Home that was never open does start.
        let late = place.data.join("page-starting");
        std::fs::write(&late, "").unwrap();
        let starts = wait_for(|| engine.find().filter(|found| found.home.is_some()));
        assert!(!starts.open);
        std::fs::remove_file(&late).unwrap();
        wait_for(|| engine.find().filter(|found| found.open));

        std::fs::write(&late, "").unwrap();
        // A changed record asks for the full check. A new file is one also where a
        // disk counts only whole seconds.
        let record = place.data.join("gateway-runtime-coords.json");
        write_whole(&record, &std::fs::read(&record).unwrap(), 0o600).unwrap();
        assert!(!process::running(&place).unwrap().open);
        assert!(engine.state.seen.as_ref().is_some_and(|(then, ..)| {
            use std::os::unix::fs::MetadataExt;
            then.ino() != std::fs::symlink_metadata(&record).unwrap().ino()
        }));
        assert!(engine.find().unwrap().open);
        process::stop(&place, &mut || drop(home.try_wait())).unwrap();
        assert_eq!(engine.find(), None);
    }

    #[test]
    fn handover_respects_an_orderly_stop_from_another_program() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let mut original = process::tests::start(&place);
        wait_for(|| process::running(&place).filter(|found| found.open));
        let icon = icon_with_state(&place, Some(Ask::Start), State::taking_over());
        icon.until(Phase::Running);
        process::stop(&place, &mut || drop(original.try_wait())).unwrap();
        icon.until(Phase::Stopped);
        assert_eq!(started(&place), 1);
        icon.quit();
    }

    #[test]
    fn home_that_stops_by_itself_comes_back_twice_and_then_says_so() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let icon = icon(&place, Some(Ask::Start));
        // Home stays at its beginning until the sign has shown it.
        let slow = place.data.join("slow");
        for start in 1..=AGAIN + 1 {
            if start > 1 {
                assert_eq!(icon.until(Phase::Starting).title, words::AGAIN);
            }
            let _ = std::fs::remove_file(&slow);
            icon.until(Phase::Running);
            assert_eq!(started(&place), start);
            std::fs::write(&slow, "").unwrap();
            std::fs::write(place.data.join("crash"), "").unwrap();
        }
        std::fs::remove_file(&slow).unwrap();
        let view = icon.until(Phase::Trouble);
        assert!(view.title.contains("more than once"), "{view:?}");
        assert_eq!((view.again, view.exact), ("start", true));
        assert_eq!(started(&place), AGAIN + 1);
        icon.ask(Ask::Start);
        icon.until(Phase::Running);
        icon.quit();
    }

    #[test]
    fn a_failed_start_gives_its_reason_and_the_next_press_tries_again() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let fail = place.data.join("fail-home");
        std::fs::write(&fail, "Port 8090 is in use, perhaps by another Home.").unwrap();
        let icon = icon(&place, Some(Ask::Open));
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.title, "Another program is in Home's place");
        assert_eq!(
            started(&place),
            1,
            "a start that failed was tried again by itself"
        );
        // The icon is opened again: the person sees why, and no page of Home.
        icon.ask(Ask::Open);
        wait_for(|| (icon.opened() == ["page"]).then_some(()));
        std::fs::remove_file(&fail).unwrap();
        std::fs::write(place.data.join("older"), "").unwrap();
        icon.ask(Ask::Start);
        icon.until(Phase::Running);
        assert!(said(&place).contains(&"home --browser".to_owned()));
        let log = std::fs::read_to_string(place.log()).unwrap();
        assert!(log.contains("Port 8090"), "{log}");
        icon.quit();
    }

    #[test]
    fn an_update_shows_its_new_version_while_it_runs() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let icon = icon(&place, Some(Ask::Start));
        icon.until(Phase::Running);
        let file = place.data.join("update-controller/status.json");
        let mut status = process::updater(&place).unwrap().0;
        let mut says = |phase: &str| {
            status["phase"] = phase.into();
            status["new_version"] = "3.2.0".into();
            write_whole(&file, status.to_string().as_bytes(), 0o600).unwrap();
        };
        says("downloading");
        icon.until(Phase::Updating);
        says("updated");
        icon.until(Phase::Running);
        icon.quit();
    }

    fn download(place: &Place, maker: &crate::release::Maker) {
        let maker = serde_json::json!({
            "maintainer_did": maker.maintainer_did,
            "publisher_gateway": maker.publisher_gateway});
        write_whole(&place.exe, b"the icon", 0o755).unwrap();
        let beside = place.exe.with_file_name("maker.json");
        write_whole(&beside, maker.to_string().as_bytes(), 0o644).unwrap();
    }

    #[test]
    fn a_reopened_installation_keeps_the_requested_startup_setting() {
        for start_with in [true, false] {
            let (_root, place, maker, _) = a_release();
            download(&place, &maker);
            write_whole(&place.data.join("fail-setup"), b"missing app", 0o600).unwrap();
            let icon = icon(&place, Some(Ask::Install { start_with }));
            let view = icon.until(Phase::Trouble);
            assert_eq!(view.again, "install");
            assert_eq!(view.install_start, Some(start_with));
            assert!(!view.start_with);
            icon.quit();
        }
    }

    #[test]
    fn a_late_setup_failure_retries_the_parts_before_home_can_start() {
        let (_root, place, maker, _) = a_release();
        download(&place, &maker);
        let fail = place.data.join("fail-setup");
        write_whole(&fail, b"missing app", 0o600).unwrap();
        let icon = icon(&place, Some(Ask::Install { start_with: false }));
        assert_eq!(icon.until(Phase::Trouble).again, "install");
        assert_eq!(started(&place), 0);
        assert_eq!(installation(&place), Installation::Unfinished);
        assert!(!place.own.join(crate::place::PART).exists());
        assert!(!place.apps.exists());
        std::fs::remove_file(fail).unwrap();
        icon.ask(Ask::Install { start_with: false });
        icon.until(Phase::Running);
        assert_eq!(said(&place).iter().filter(|s| *s == "setup").count(), 2);
        assert_eq!(started(&place), 1);
        icon.quit();
    }

    #[test]
    fn a_failed_startup_setting_stays_on_the_page_until_a_retry() {
        let (_root, place, maker, _) = a_release();
        download(&place, &maker);
        write_whole(&place.config, b"not a folder", 0o600).unwrap();
        let icon = icon(&place, Some(Ask::Install { start_with: true }));
        let view = icon.until(Phase::Running);
        assert!(view.start_failed && !view.start_with);
        assert!(view.text.contains("startup"));
        std::fs::remove_file(&place.config).unwrap();
        icon.ask(Ask::StartWithComputer(true));
        wait_for(|| {
            let view = icon.board.now().0;
            (view.start_with && !view.start_failed).then_some(())
        });
        assert_eq!(std::fs::read(place.own.join("startup")).unwrap(), b"on");
        icon.quit();
    }

    #[test]
    fn opening_while_starting_keeps_the_startup_warning_until_running() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        write_whole(&place.config, b"not a folder", 0o600).unwrap();
        let slow = place.data.join("slow");
        std::fs::write(&slow, "").unwrap();
        let icon = icon(&place, Some(Ask::Start));
        icon.until(Phase::Starting);
        icon.ask(Ask::StartWithComputer(true));
        wait_for(|| icon.board.now().0.start_failed.then_some(()));
        icon.ask(Ask::Open);
        // Wait for the icon to process Open before letting Home become ready.
        icon.ask(Ask::Page);
        wait_for(|| (icon.opened() == ["page"]).then_some(()));
        std::fs::remove_file(slow).unwrap();
        let view = icon.until(Phase::Running);
        icon.quit();
        assert!(view.start_failed && !view.start_with);
        assert!(view.text.contains("could not save the startup setting"));
    }

    #[test]
    fn opening_home_accepts_startup_off_and_allows_handover() {
        let (_root, place, maker, _) = a_release();
        download(&place, &maker);
        write_whole(&place.config, b"not a folder", 0o600).unwrap();
        let icon = icon(&place, Some(Ask::Install { start_with: true }));
        let view = icon.until(Phase::Running);
        assert!(view.start_failed && !view.start_with);
        icon.ask(Ask::Open);
        wait_for(|| icon.opened().iter().any(|s| s == "home").then_some(()));
        let view = wait_for(|| {
            let (view, count) = icon.board.now();
            icon.board.told(count);
            (!view.start_failed).then_some(view)
        });
        assert!(!view.start_with);
        assert_eq!(started(&place), 1);
        if cfg!(target_os = "linux") {
            wait_for(|| icon.end.is_finished().then_some(()));
            assert_eq!(
                icon.end.join().unwrap(),
                End::HandOver(place.own.join(crate::place::PART))
            );
            process::stop(&place, &mut || {}).unwrap();
        } else {
            icon.quit();
        }
    }

    #[test]
    fn one_press_installs_home_starts_it_and_lets_it_start_with_the_computer() {
        let (_root, place, maker, files) = a_release();
        download(&place, &maker);
        let icon = icon(&place, Some(Ask::Open));
        let view = icon.until(Phase::New);
        wait_for(|| (icon.opened() == ["page"]).then_some(()));
        assert!(
            !view.start_with && !place.program().exists(),
            "something came without a press"
        );
        // The maker's place gives no answer until the page has shown the work.
        let held = files.lock().unwrap();
        icon.ask(Ask::Install { start_with: true });
        assert_eq!(icon.until(Phase::Installing).step, 1);
        drop(held);
        let view = icon.until(Phase::Running);
        assert!(view.start_with);
        assert_eq!(view.version, "3.1.0");
        assert_eq!(icon.opened(), ["page"], "the page itself goes on to Home");
        if cfg!(target_os = "linux") {
            // From the folder of downloads into its own, and Home goes on.
            icon.board.told(icon.board.now().1);
            let new = place.own.join(crate::place::PART);
            assert_eq!(icon.end.join().unwrap(), End::HandOver(new.clone()));
            assert!(process::running(&place).is_some());
            assert_eq!(std::fs::read(new).unwrap(), b"the icon");
            assert!(place.own.join("maker.json").exists());
            process::stop(&place, &mut || {}).unwrap();
        } else {
            icon.quit();
        }
    }

    #[test]
    fn a_download_beside_a_home_from_the_command_asks_before_it_stays() {
        let root = tempfile::tempdir().unwrap();
        let mut place = fake_home(root.path());
        let source = serde_json::json!({"default_source": "default", "sources": [
            {"name": "default", "install_path": place.program(), "installed_version": "3.1.0"}]});
        let sources = place.data.join("sources.json");
        write_whole(&sources, source.to_string().as_bytes(), 0o644).unwrap();
        place.exe = root.path().join(if cfg!(target_os = "macos") {
            "Downloads/ElastOS Home.app/Contents/MacOS/ElastOS Home"
        } else {
            "Downloads/elastos-home-icon"
        });
        let maker = crate::release::Maker {
            maintainer_did: String::new(),
            publisher_gateway: String::new(),
        };
        download(&place, &maker);
        let icon = icon(&place, Some(Ask::Open));
        let shown = || Some(icon.board.now().0).filter(|view| !view.version.is_empty());
        let view = wait_for(shown);
        assert_eq!(view.phase, Phase::New);
        assert_eq!([view.title.as_str(), &view.text], words::HERE_ALREADY);
        assert_eq!(crate::menu::says(&view), words::HERE_ALREADY[0]);
        wait_for(|| (icon.opened() == ["page"]).then_some(()));
        // The way for sign-in may not name a place that goes away.
        icon.ask(Ask::StartWithComputer(true));
        wait_for(|| (icon.opened() == ["page", "page"]).then_some(()));
        assert!(!system::starts_with_computer(&place));
        icon.ask(Ask::Start);
        wait_for(|| (icon.opened() == ["page"; 3]).then_some(()));
        assert_eq!(started(&place), 0, "something came without a press");
        // A Mac's own folder of apps is no place for a test.
        if cfg!(target_os = "linux") {
            icon.ask(Ask::Install { start_with: true });
            assert!(icon.until(Phase::Running).start_with);
            assert_eq!(said(&place), ["home --browser --no-open"]);
            icon.board.told(icon.board.now().1);
            let new = place.own.join(crate::place::PART);
            assert_eq!(icon.end.join().unwrap(), End::HandOver(new));
            process::stop(&place, &mut || {}).unwrap();
        } else {
            icon.quit();
        }
    }

    // The Linux fixture places the desktop entry entirely inside the test Home.
    #[cfg(target_os = "linux")]
    #[test]
    fn retry_places_only_the_icon_and_starts_home_once() {
        let (_root, place, maker, _) = a_release();
        download(&place, &maker);
        write_whole(&place.apps, b"occupied", 0o600).unwrap();
        let icon = icon(&place, Some(Ask::Install { start_with: true }));
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.title, "Home is installed. Its icon is missing.");
        assert_eq!((view.again, view.version.as_str()), ("install", "3.1.0"));
        assert_eq!(
            crate::menu::pressed(&view, crate::menu::number(&Ask::Start)),
            None
        );
        icon.ask(Ask::Start);
        wait_for(|| (icon.opened() == ["page"]).then_some(()));
        assert_eq!(icon.board.now().0, view);
        assert_eq!(started(&place), 0);
        assert!(!system::starts_with_computer(&place));
        std::fs::remove_file(&place.apps).unwrap();
        icon.ask(Ask::Install { start_with: true });
        assert!(icon.until(Phase::Running).start_with);
        let calls = said(&place);
        for op in ["install-release", "setup"] {
            assert_eq!(calls.iter().filter(|line| line.as_str() == op).count(), 1);
        }
        assert_eq!(started(&place), 1);
        icon.quit();
    }

    #[test]
    fn quit_during_installation_cancels_the_start() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let (events, taken) = channel();
        events.send(Event::Ask(Ask::Quit)).unwrap();
        events.send(Event::Installed(Ok(()), false)).unwrap();
        let engine = Engine {
            place: place.clone(),
            events,
            board: Board::default(),
            first: None,
            state: State {
                busy: Some(Phase::Installing),
                ..State::default()
            },
            open: Box::new(|_| {}),
        };
        assert_eq!(engine.run(taken), End::Quit);
        assert!(!place.log().exists());
    }

    #[test]
    fn an_installation_that_was_refused_says_why_and_changes_nothing() {
        let (_root, place, maker, files) = a_release();
        download(&place, &maker);
        let previous = place.own.join(crate::place::PART);
        place.make_own().unwrap();
        write_whole(&previous, b"previous icon", 0o755).unwrap();
        let good = files.lock().unwrap().clone();
        files.lock().unwrap().get_mut("release.json").unwrap()[40] ^= 1;
        let icon = icon(&place, None);
        icon.ask(Ask::Install { start_with: true });
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.title, "This Home is not from its maker");
        assert_eq!((view.again, view.start_with), ("install", false));
        assert!(!place.program().exists() && !place.data.exists());
        assert_eq!(std::fs::read(previous).unwrap(), b"previous icon");
        assert!(!place.own.join("maker.json").exists());
        assert!(!place.apps.exists());
        *files.lock().unwrap() = good;
        icon.ask(Ask::Install { start_with: false });
        assert!(!icon.until(Phase::Running).start_with);
        icon.quit();
    }

    #[test]
    fn a_link_refuses_removal_but_the_icon_can_still_open_its_running_home() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let icon = icon(&place, Some(Ask::Start));
        icon.until(Phase::Running);
        std::os::unix::fs::symlink(root.path(), place.data.join("tools")).unwrap();
        icon.ask(Ask::Remove { everything: false });
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.title, "Home is still here");
        assert!(view.text.contains("tools is a link"), "{view:?}");
        assert_eq!(view.again, "remove");
        assert!(!view.exact && view.removal_paused);
        assert!(std::fs::read_to_string(place.log())
            .unwrap()
            .contains("tools is a link"));
        assert!(process::running(&place).is_some());
        icon.ask(Ask::Open);
        icon.until(Phase::Running);
        assert_eq!(icon.opened(), ["home"]);
        assert_eq!(started(&place), 1);
        assert_eq!(icon.quit(), End::Quit);
    }

    #[test]
    fn a_refused_removal_after_handover_still_lets_the_icon_open_home() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let mut original = process::tests::start(&place);
        wait_for(|| process::running(&place).filter(|found| found.open));
        let icon = icon_with_state(&place, Some(Ask::Start), State::taking_over());
        icon.until(Phase::Running);
        std::os::unix::fs::symlink(root.path(), place.data.join("tools")).unwrap();
        icon.ask(Ask::Remove { everything: false });
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.title, "Home is still here");
        assert!(view.text.contains("tools is a link"), "{view:?}");
        assert!(view.running_during_trouble && !view.exact && view.removal_paused);
        icon.ask(Ask::Open);
        assert_eq!(wait_for(|| icon.opened().first().cloned()), "home");
        icon.until(Phase::Running);
        assert_eq!(started(&place), 1);
        process::stop(&place, &mut || drop(original.try_wait())).unwrap();
        assert_eq!(icon.quit(), End::Quit);
    }

    #[test]
    fn an_approval_keeps_home_running_and_shows_how_to_retry_removal() {
        use crate::menu::{items, number, pressed, Item};

        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let icon = icon(&place, Some(Ask::Start));
        icon.until(Phase::Running);
        let path = place.data.join("update-controller/owner-action.json");
        let approval = br#"{"schema":"elastos.home-update-owner/v1","queued":false}"#;
        write_whole(&path, approval, 0o600).unwrap();
        icon.ask(Ask::Remove { everything: true });
        let view = icon.until(Phase::Trouble);
        assert_eq!(view.again, "remove");
        assert!(view.text.contains("You approved a Home update."));
        assert!(view.text.contains("Move that item to a new empty folder"));
        assert!(view.text.contains("then try to remove Home again."));
        assert!(view.text.contains(path.to_string_lossy().as_ref()));
        assert!(view.removal_paused);
        assert_eq!(pressed(&view, number(&Ask::Open)), Some(Ask::Open));
        assert_eq!(pressed(&view, number(&Ask::Stop)), Some(Ask::Stop));
        assert_eq!(pressed(&view, number(&Ask::Start)), None);
        assert!(items(&view).contains(&Item::Does {
            name: "Stop Home and quit",
            ask: Ask::Quit,
            on: None,
        }));
        assert!(process::running(&place).is_some());
        assert!(!said(&place).iter().any(|line| line == "controller asked"));

        icon.ask(Ask::Open);
        wait_for(|| (icon.opened() == ["home"]).then_some(()));
        icon.until(Phase::Running);
        icon.ask(Ask::Stop);
        icon.until(Phase::Stopped);
        icon.ask(Ask::Remove { everything: true });
        let stopped = icon.until(Phase::Trouble);
        assert_eq!(pressed(&stopped, number(&Ask::Stop)), None);
        assert_eq!(pressed(&stopped, number(&Ask::Start)), Some(Ask::Start));
        let saved = root.path().join("saved");
        std::fs::rename(path, &saved).unwrap();
        icon.ask(Ask::Remove { everything: true });
        icon.until(Phase::Removed);
        icon.board.told(u64::MAX);
        assert_eq!(icon.end.join().unwrap(), End::Quit);
        assert_eq!(std::fs::read(saved).unwrap(), approval);
        assert!(!place.data.exists());
    }

    #[test]
    fn home_is_removed_and_the_icon_ends_when_the_page_has_said_so() {
        for everything in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let place = fake_home(root.path());
            let photo = place.data.join("Users/me/photo.jpg");
            write_whole(&photo, b"mine", 0o600).unwrap();
            system::start_with_computer(&place, true).unwrap();
            let icon = icon(&place, Some(Ask::Start));
            icon.until(Phase::Running);
            icon.ask(Ask::AskRemove);
            wait_for(|| (icon.opened() == ["page#remove"]).then_some(()));
            assert!(place.program().exists());
            icon.ask(Ask::Remove { everything });
            let view = icon.until(Phase::Removed);
            let words = if everything {
                words::ALL_GONE
            } else {
                words::MINE_STAYS
            };
            assert_eq!(view.text, words);
            assert_eq!(photo.exists(), !everything);
            assert!(!place.program().exists() && !place.own.exists());
            assert!(!system::starts_with_computer(&place));
            assert_eq!(process::running(&place), None);
            // A press that comes too late starts nothing.
            icon.ask(Ask::Start);
            assert!(!icon.end.is_finished());
            icon.board.told(u64::MAX);
            assert_eq!(icon.end.join().unwrap(), End::Quit);
            assert!(!place.own.exists(), "the icon left something behind");
        }
    }

    #[test]
    fn cleanup_failure_after_deletion_reports_the_missing_folder() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        write_whole(&place.data.join("Users/me/photo.jpg"), b"mine", 0o600).unwrap();
        // A regular file in the path makes desktop cleanup fail.
        write_whole(&place.config, b"file", 0o600).unwrap();
        let icon = icon(&place, Some(Ask::Remove { everything: true }));
        let view = icon.until(Phase::Trouble);
        assert!(!place.data.exists());
        assert!(view.text.contains("Your Home folder is gone"), "{view:?}");
        assert_eq!((view.again, view.exact), ("remove", true));

        // Try again opens a fresh removal form with Keep selected.
        std::fs::remove_file(&place.config).unwrap();
        icon.ask(Ask::Remove { everything: false });
        let view = icon.until(Phase::Removed);
        assert_eq!(view.text, words::ALL_GONE);
        icon.board.told(u64::MAX);
        assert_eq!(icon.end.join().unwrap(), End::Quit);
    }

    #[test]
    fn a_home_that_a_system_service_owns_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        std::fs::create_dir(place.data.join("managed-install")).unwrap();
        let icon = icon(&place, Some(Ask::Start));
        let view = icon.until(Phase::Trouble);
        assert_eq!(
            (view.title.as_str(), view.again),
            ("An administrator looks after this Home", "")
        );
        icon.ask(Ask::Remove { everything: true });
        let view = wait_for(|| {
            let view = icon.board.now().0;
            (view.title == "Home is still here").then_some(view)
        });
        assert!(view.text.contains("administrator") && !view.removal_paused);
        assert!(place.program().exists() && place.data.exists());
        assert_eq!(started(&place), 0);
        icon.quit();
        assert!(Path::new(&place.program()).exists());
    }
}
