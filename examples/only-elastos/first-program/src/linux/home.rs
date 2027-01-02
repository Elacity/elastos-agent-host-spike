//! Home, the only program that this computer runs for people.

use super::screen::{self, say};
use super::{parts, sys, Never, System, DATA, PEOPLE};
use crate::state::{Other, State};
use crate::{record, statement};
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Home's own number in the system. It has no other rights than its files.
const PERSON: u32 = 1000;
const SYSTEM: &str = "/elastos";
const GROUP: &str = "/sys/fs/cgroup/home";
const ADDRESS: ([u8; 4], u16) = ([127, 0, 0, 1], 8090);
/// A new system that has not opened Home by then has failed.
const COME_UP: Duration = Duration::from_secs(300);
const CLOSE: Duration = Duration::from_secs(60);
/// Home ends early this many times before the box stops trying at once.
const EARLY: u32 = 5;
const LINES: usize = 200;
/// Home's own list of the apps in its folder.
const LIST: &str = "install-cids.json";
const LONGEST_LIST: u64 = 4 << 20;

/// Show the fixed parts of the system inside Home's folder. They are read-only
/// there too, and everything else in the folder belongs to people.
pub fn lay_out(fixed: &[&str]) -> Result<(), String> {
    let people = folder(None, PEOPLE)?;
    make(&people, "elastos", true)?;
    for part in fixed {
        let whole = Path::new(part);
        if !whole
            .components()
            .all(|one| matches!(one, std::path::Component::Normal(_)))
        {
            return Err(format!("the system names an odd part {part:?}"));
        }
        let from = format!("{SYSTEM}/{part}");
        let is_folder = Path::new(&from).is_dir();
        let mut at = folder(Some(&people), "elastos")?;
        let names: Vec<_> = whole.iter().filter_map(|name| name.to_str()).collect();
        for (index, name) in names.iter().enumerate() {
            let last = index + 1 == names.len();
            make(&at, name, !last || is_folder)?;
            at = open(Some(&at), name, !last || is_folder)?;
        }
        // The open descriptor, not the name: nobody can point it elsewhere.
        sys::show(&from, &format!("/proc/self/fd/{}", at.as_raw_fd()))?;
    }
    Ok(())
}

/// Write the rows of the system's apps into Home's own list. Home does not run
/// yet, but it wrote what is there, so nothing in the folder is trusted: a link
/// is not followed, and what is not a plain file is put aside.
pub fn record(apps: Option<&Map<String, Value>>) -> Result<(), String> {
    let Some(apps) = apps else { return Ok(()) };
    let wrong = |error: io::Error| format!("the list of apps: {error}");
    let at = folder(
        Some(&folder(Some(&folder(None, PEOPLE)?), "elastos")?),
        "capsules",
    )?;
    make(&at, LIST, false)?;
    let inside = format!("/proc/self/fd/{}", at.as_raw_fd());
    let (list, new) = (
        format!("{inside}/{}", LIST),
        format!("{inside}/.{}.new", LIST),
    );
    let mut old = Vec::new();
    File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&list)
        .and_then(|file| file.take(LONGEST_LIST).read_to_end(&mut old))
        .map_err(wrong)?;
    let text = record::with_the_systems_apps(&old, &format!("{DATA}/capsules"), apps);
    if text == old {
        return Ok(());
    }
    match fs::remove_file(&new) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(wrong(error)),
        _ => {}
    }
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)
        .and_then(|mut file| {
            file.write_all(&text)?;
            std::os::unix::fs::fchown(&file, Some(PERSON), Some(PERSON))?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&new, &list))
        .map_err(wrong)
}

fn folder(at: Option<&OwnedFd>, name: &str) -> Result<OwnedFd, String> {
    open(at, name, true)
}

/// Open without ever following a link.
fn open(at: Option<&OwnedFd>, name: &str, is_folder: bool) -> Result<OwnedFd, String> {
    let text = CString::new(name).map_err(|_| "a name has a zero byte".to_owned())?;
    let at = at.map_or(libc::AT_FDCWD, |at| at.as_raw_fd());
    let kind = if is_folder { libc::O_DIRECTORY } else { 0 };
    let flags = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC | kind;
    // SAFETY: the text ends with a zero byte and lives through the call.
    let made = unsafe { libc::openat(at, text.as_ptr(), flags) };
    if made < 0 {
        return Err(format!("{name}: {}", io::Error::last_os_error()));
    }
    // SAFETY: Linux just gave us this descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(made) })
}

/// Make sure that `name` is a folder or a file in `at`. Something else with that
/// name is a person's: it is put aside under another name and kept.
fn make(at: &OwnedFd, name: &str, is_folder: bool) -> Result<(), String> {
    let text = CString::new(name).map_err(|_| "a name has a zero byte".to_owned())?;
    let wrong = |what: &str| format!("{what} {name}: {}", io::Error::last_os_error());
    // SAFETY: all fields are plain numbers, so zero is a value.
    let mut facts: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the text and `facts` live through the call.
    let there = unsafe {
        libc::fstatat(
            at.as_raw_fd(),
            text.as_ptr(),
            &mut facts,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } == 0;
    let want = if is_folder {
        libc::S_IFDIR
    } else {
        libc::S_IFREG
    };
    if there && facts.st_mode & libc::S_IFMT == want {
        return Ok(());
    }
    if there {
        let kept = (1..1000).find_map(|number| {
            let aside = CString::new(format!("{name}.kept-{number}")).ok()?;
            // SAFETY: both texts live through the call.
            let moved = unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    at.as_raw_fd(),
                    text.as_ptr(),
                    at.as_raw_fd(),
                    aside.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            (moved == 0).then_some(aside)
        });
        let kept = kept.ok_or_else(|| wrong("cannot put aside"))?;
        say(&format!(
            "{name} was in the way and is now {}.",
            kept.to_string_lossy()
        ));
    }
    // SAFETY: the text lives through the calls; the rest are plain numbers.
    let made = unsafe {
        match is_folder {
            true => libc::mkdirat(at.as_raw_fd(), text.as_ptr(), 0o700),
            false => {
                let kind = libc::S_IFREG | 0o600;
                libc::mknodat(at.as_raw_fd(), text.as_ptr(), kind, 0)
            }
        }
    };
    // SAFETY: as above.
    let given = made == 0
        && unsafe {
            let flags = libc::AT_SYMLINK_NOFOLLOW;
            libc::fchownat(at.as_raw_fd(), text.as_ptr(), PERSON, PERSON, flags)
        } == 0;
    if given {
        Ok(())
    } else {
        Err(wrong("cannot make"))
    }
}

/// What Home said last. It stays in memory only.
type Said = Arc<Mutex<VecDeque<String>>>;

struct Running {
    number: i32,
    since: Instant,
}

fn start(said: &Said) -> Result<Running, String> {
    let group = CString::new(format!("{GROUP}/cgroup.procs")).map_err(|error| error.to_string())?;
    let mut home = Command::new(format!("{DATA}/bin/elastos"));
    home.args(["gateway", "--addr", "127.0.0.1:8090"])
        .env_clear()
        .env("HOME", PEOPLE)
        .env("XDG_DATA_HOME", PEOPLE)
        .env("TMPDIR", "/tmp")
        .env("LANG", "C.UTF-8")
        .env("PATH", format!("{DATA}/bin"))
        .env("ELASTOS_FIXED_HOST", "1")
        .current_dir(DATA)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: between fork and exec only plain calls run; `group` was made
    // before the fork.
    unsafe {
        home.pre_exec(move || give_up_rights(&group));
    }
    let mut child = home.spawn().map_err(|error| error.to_string())?;
    for from in [
        child.stdout.take().map(OwnedFd::from),
        child.stderr.take().map(OwnedFd::from),
    ]
    .into_iter()
    .flatten()
    {
        let said = said.clone();
        std::thread::spawn(move || listen(File::from(from), &said));
    }
    let number = i32::try_from(child.id()).map_err(|error| error.to_string())?;
    Ok(Running {
        number,
        since: Instant::now(),
    })
}

fn listen(from: File, said: &Said) {
    let mut lines = BufReader::new(from);
    let mut line = Vec::new();
    // A line without an end is cut, so Home cannot fill the memory.
    while matches!(
        lines.by_ref().take(4096).read_until(b'\n', &mut line),
        Ok(1..)
    ) {
        let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
        if said.len() == LINES {
            said.pop_front();
        }
        said.push_back(String::from_utf8_lossy(&line).trim_end().to_owned());
        line.clear();
    }
}

/// In the new process: join Home's group, then become an ordinary user for good.
fn give_up_rights(group: &CString) -> io::Result<()> {
    let checked = |good: bool| {
        if good {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    // SAFETY: plain calls; the text and the number live through them.
    unsafe {
        let file = libc::open(group.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        checked(file >= 0 && libc::write(file, c"0".as_ptr().cast(), 1) == 1)?;
        checked(libc::setsid() >= 0)?;
        for right in 0..64 {
            // Linux says EINVAL after the last right that it knows.
            if libc::prctl(libc::PR_CAPBSET_DROP, right, 0, 0, 0) != 0 {
                break;
            }
        }
        checked(libc::setgroups(0, std::ptr::null()) == 0)?;
        checked(libc::setresgid(PERSON, PERSON, PERSON) == 0)?;
        checked(libc::setresuid(PERSON, PERSON, PERSON) == 0)?;
        checked(libc::setuid(0) != 0)?;
        checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0)?;
    }
    Ok(())
}

/// Home answers, and says that it is well.
fn answers() -> bool {
    let limit = Duration::from_secs(2);
    let ask = || -> io::Result<bool> {
        let mut line = TcpStream::connect_timeout(&SocketAddr::from(ADDRESS), limit)?;
        line.set_read_timeout(Some(limit))?;
        line.write_all(
            b"GET /healthz HTTP/1.1\r\nHost: localhost:8090\r\nConnection: close\r\n\r\n",
        )?;
        let mut first = [0; 12];
        line.read_exact(&mut first)?;
        Ok(&first == b"HTTP/1.1 200")
    };
    ask().unwrap_or(false)
}

/// Whether Linux holds this program to a list of system calls. A Home that does
/// not know the switch would run without one and say nothing.
fn bound(number: i32) -> bool {
    fs::read_to_string(format!("/proc/{number}/status"))
        .is_ok_and(|text| text.lines().any(|line| line == "Seccomp:\t2"))
}

/// The signal that Linux sends when a program ends, as something to wait for.
/// Call it before the first thread starts: a thread that does not hold the
/// signal back would swallow it.
pub fn ends() -> Result<OwnedFd, String> {
    // SAFETY: `signals` is ours; the calls only read and write it.
    let made = unsafe {
        let mut signals: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGCHLD);
        libc::pthread_sigmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
        libc::signalfd(-1, &signals, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK)
    };
    if made < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    // SAFETY: Linux just gave us this descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(made) })
}

/// Take leave of every program that has ended, also of those whose starter ended
/// first. Says whether `home` was among them.
fn ended(signal: &OwnedFd, home: Option<i32>) -> bool {
    let mut news = [0u8; 1024];
    // SAFETY: the buffer is ours and its length goes with it.
    unsafe { libc::read(signal.as_raw_fd(), news.as_mut_ptr().cast(), news.len()) };
    let mut gone = false;
    loop {
        let mut status = 0;
        // SAFETY: `status` is ours.
        let number = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if number <= 0 {
            return gone;
        }
        gone |= Some(number) == home;
    }
}

enum Next {
    Restart,
    Off,
}

struct Watcher<'a> {
    system: &'a System,
    door: bool,
    said: Said,
    signal: OwnedFd,
    home: Option<Running>,
    open: bool,
    early: u32,
    again: Option<Instant>,
}

/// Runs Home until the computer stops.
pub fn stay(system: &System, door: bool, signal: OwnedFd) -> Result<Never, String> {
    fs::create_dir(GROUP).map_err(|error| format!("Home's group: {error}"))?;
    let mut watcher = Watcher {
        system,
        door,
        said: Said::default(),
        signal,
        home: None,
        open: false,
        early: 0,
        again: Some(Instant::now()),
    };
    let next = watcher.run()?;
    watcher.close()?;
    say("Home is closed.");
    if let Err(why) = sys::unmount_whole(PEOPLE) {
        say(&format!("Your part of the disk is still in use: {why}"));
    }
    sys::power(match next {
        Next::Restart => sys::Power::Restart,
        Next::Off => sys::Power::Off,
    })
}

impl Watcher<'_> {
    fn run(&mut self) -> Result<Next, String> {
        let begun = Instant::now();
        let mut keyboard = true;
        loop {
            if self.again.is_some_and(|at| at <= Instant::now()) {
                self.again = None;
                match start(&self.said) {
                    Ok(home) => self.home = Some(home),
                    Err(why) => {
                        say(&format!("Home does not start: {why}"));
                        self.not_open_for_long();
                    }
                }
            }
            if let Some(home) = self.home.as_ref().filter(|_| !self.open && answers()) {
                if !bound(home.number) {
                    let _ = fs::write(format!("{GROUP}/cgroup.kill"), "1");
                    return Err("this version of Home does not keep to the written list".into());
                }
                self.open = true;
                self.came_up()?;
            }
            let failed = begun.elapsed() > COME_UP || self.early >= EARLY;
            if self.system.told.trying && !self.open && failed {
                say("This version does not open Home. The computer goes back to the earlier one.");
                return Ok(Next::Restart);
            }
            let wait = if self.open {
                None
            } else {
                Some(Duration::from_millis(200))
            };
            let from = [self.signal.as_raw_fd(), libc::STDIN_FILENO];
            let heard = sys::ready(&from[..if keyboard { 2 } else { 1 }], wait)?;
            if heard[0] && ended(&self.signal, self.home.as_ref().map(|home| home.number)) {
                self.not_open_for_long();
            }
            if heard.get(1) == Some(&true) {
                match screen::line() {
                    None => keyboard = false,
                    Some(word) => {
                        if let Some(next) = self.told(&word) {
                            return Ok(next);
                        }
                    }
                }
            }
        }
    }

    /// Home has ended or did not start. It starts again, slower each time.
    fn not_open_for_long(&mut self) {
        let lived = self
            .home
            .take()
            .map_or(Duration::ZERO, |home| home.since.elapsed());
        self.early = if lived > Duration::from_secs(60) {
            1
        } else {
            self.early + 1
        };
        self.open = false;
        // Whatever Home left behind ends too, before the next one starts.
        let _ = fs::write(format!("{GROUP}/cgroup.kill"), "1");
        let wait = Duration::from_secs(u64::from(self.early.min(EARLY)).pow(2));
        say(&match wait.as_secs() {
            1 => "Home has ended. It starts again now.".to_owned(),
            seconds => format!("Home has ended. It starts again in {seconds} seconds."),
        });
        self.again = Some(Instant::now() + wait);
    }

    fn came_up(&mut self) -> Result<(), String> {
        let told = &self.system.told;
        let mut before = None;
        let state = self.system.change(|state| {
            before = Some(state);
            let new = match told.trying {
                true => state.came_up(told.slot),
                false => state.after_a_failed_try()?,
            };
            (new != state).then_some(new)
        })?;
        let version = self.system.now.version;
        match (told.trying, before) {
            (true, Some(State { good, .. })) if good != told.slot => {
                say(&format!(
                    "This computer now runs version {version}. The earlier one is kept: type back."
                ));
            }
            (
                false,
                Some(State {
                    other: Other::New, ..
                }),
            ) if state.other == Other::Failed => {
                say(&format!("The new version did not open Home. This computer runs version {version} again."));
            }
            _ => {}
        }
        let since = fs::read_to_string("/proc/uptime").unwrap_or_default();
        let since = since.split(' ').next().unwrap_or("?");
        say(&format!(
            "Home is open, {since} seconds after the start of this computer."
        ));
        say(match self.door {
            true => "Open it at http://localhost:8090/home/ on the computer that runs this box.",
            false => "This version of the box does not let other computers in yet.",
        });
        say(screen::HELP);
        Ok(())
    }

    /// Somebody typed a word on the box itself.
    fn told(&mut self, word: &str) -> Option<Next> {
        match word {
            "update" => match parts::with_update(&self.system.disk, |file| {
                say("Reading the new version. This computer stays as it is until that is done.");
                self.system.take(file)
            }) {
                Ok(new) => {
                    say(&format!(
                        "Version {} is ready. This computer starts it now.",
                        new.version
                    ));
                    return Some(Next::Restart);
                }
                Err(why) => say(&format!("No update: {why}.")),
            },
            "back" => match self.back() {
                Ok(version) => {
                    say(&format!(
                        "This computer starts version {version} now. Your files stay."
                    ));
                    return Some(Next::Restart);
                }
                Err(why) => say(&format!("No way back: {why}.")),
            },
            "log" => {
                let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
                for line in said.iter() {
                    say(line);
                }
            }
            "restart" => return Some(Next::Restart),
            "off" => return Some(Next::Off),
            _ => say(screen::HELP),
        }
        None
    }

    fn back(&self) -> Result<statement::Version, String> {
        let earlier = self.system.earlier()?;
        statement::may_go_back(&self.system.now, &earlier)?;
        self.system
            .change(|state| Some(state.trying(Other::Good)))?;
        Ok(earlier.version)
    }

    /// Ask Home to end, wait for it, and end what is left.
    fn close(&mut self) -> Result<(), String> {
        let end = Instant::now() + CLOSE;
        if let Some(home) = &self.home {
            say("Home is closing.");
            // SAFETY: plain numbers. Nobody has waited for this process yet, so
            // the number is still Home's.
            unsafe { libc::kill(home.number, libc::SIGTERM) };
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                sys::ready(&[self.signal.as_raw_fd()], Some(left))?;
                if ended(&self.signal, Some(home.number)) {
                    break;
                }
            }
        }
        fs::write(format!("{GROUP}/cgroup.kill"), "1").map_err(|error| error.to_string())?;
        while left_in_group() && Instant::now() < end + CLOSE {
            sys::ready(&[self.signal.as_raw_fd()], Some(Duration::from_millis(200)))?;
            ended(&self.signal, None);
        }
        Ok(())
    }
}

fn left_in_group() -> bool {
    fs::read_to_string(format!("{GROUP}/cgroup.events"))
        .is_ok_and(|text| text.lines().any(|line| line == "populated 1"))
}
