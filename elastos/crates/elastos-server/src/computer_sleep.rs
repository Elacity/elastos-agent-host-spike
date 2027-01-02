//! The sleep of the computer that Home runs on, for a person who is away.
//!
//! While somebody looks at Home from another device, the computer does not
//! fall asleep from idling. And when the owner wants it, and the system can,
//! a call at Home's address wakes the sleeping computer. Both are asked of the
//! system's own programs, as any person at the computer may; Home takes no
//! right for it. Both end with Home, also when Home ends badly: each program
//! reads a line from Home, and stops when that line is cut.
//! Design: `docs/HOME_AWAY.md`.
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::process::{Child, ChildStdin, Command};
use tokio::time::Instant;

/// The owner's yes in `config.toml`: a call at Home's address may wake it.
pub(crate) const WAKE_WHEN_ASKED: &str = "wake_when_asked";
/// How long a look from another device keeps the computer awake. The page asks
/// every ten seconds while somebody looks at it, and never while it is hidden.
const LOOK_LASTS: Duration = Duration::from_secs(120);
/// More doors than this no Home has.
const MAX_DOORS: usize = 4;
/// A program that was told to end has long ended by then.
const PROGRAM_ENDS: Duration = Duration::from_secs(5);

type StayAwake = dyn Fn() -> Command + Send + Sync;
type Announce = dyn Fn(Place) -> Command + Send + Sync;

/// What this system has. Each program stands at its fixed place, in the
/// function that names it.
#[derive(Clone)]
struct Tools {
    /// The computer stays awake as long as this program runs.
    stay_awake: Option<Arc<StayAwake>>,
    /// Tells the devices at home that a door is open here. One of them stays
    /// on while this computer sleeps, and wakes it for whoever knocks.
    announce: Option<Arc<Announce>>,
    /// Whether the system wakes at all when it is asked.
    wakes: fn() -> Option<bool>,
}

impl Tools {
    #[cfg(target_os = "macos")]
    fn of_this_system() -> Self {
        Self {
            stay_awake: Some(Arc::new(caffeinate)),
            announce: Some(Arc::new(dns_sd)),
            wakes: ask_macos,
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn of_this_system() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            stay_awake: Some(Arc::new(systemd_inhibit)),
            #[cfg(not(target_os = "linux"))]
            stay_awake: None,
            announce: None,
            wakes: || None,
        }
    }
}

#[cfg(target_os = "macos")]
fn caffeinate() -> Command {
    let mut command = Command::new("/usr/bin/caffeinate");
    command.args(["-i", "-s", "/bin/cat"]);
    command
}

#[cfg(target_os = "linux")]
fn systemd_inhibit() -> Command {
    let mut command = Command::new("/usr/bin/systemd-inhibit");
    command.args([
        "--what=idle",
        "--mode=block",
        "--who=Home",
        "--why=Somebody uses Home from another device",
        "/bin/cat",
    ]);
    command
}

#[cfg(target_os = "macos")]
fn dns_sd((kind, port): Place) -> Command {
    let port = port.to_string();
    until_the_line_is_cut(&["/usr/bin/dns-sd", "-R", ".", kind, "local", &port])
}

/// For a program that does not read its line itself. The shell starts this one
/// program and ends that one, by its number.
#[cfg(any(all(test, unix), target_os = "macos"))]
fn until_the_line_is_cut(program: &[&str]) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            "\"$@\" & p=$!; /bin/cat >/dev/null; kill \"$p\"; wait \"$p\"",
            "sh",
        ])
        .args(program);
    command
}

#[cfg(target_os = "macos")]
fn ask_macos() -> Option<bool> {
    let shown = std::process::Command::new("/usr/bin/pmset")
        .arg("-g")
        .env_clear()
        .output()
        .ok()?;
    wakes_when_asked(&String::from_utf8_lossy(&shown.stdout))
}

/// `womp` is macOS's own name for waking when it is asked. A computer that
/// cannot do it does not list it.
#[cfg(any(all(test, unix), target_os = "macos"))]
fn wakes_when_asked(shown: &str) -> Option<bool> {
    shown.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next()? == "womp").then(|| words.next() == Some("1"))
    })
}

/// The kind of a door, in the words of the system, and its port.
type Place = (&'static str, u16);

/// A program that ends with Home: it is over when this line is cut.
struct EndsWithHome {
    child: Child,
    line: ChildStdin,
}

impl EndsWithHome {
    /// The program has to end when its input does.
    fn start(mut command: Command) -> std::io::Result<Self> {
        let mut child = command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let line = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
        Ok(Self { child, line })
    }

    async fn end(self) {
        let Self { mut child, line } = self;
        drop(line);
        if tokio::time::timeout(PROGRAM_ENDS, child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }
}

#[derive(Default)]
struct Held {
    until: Option<Instant>,
    /// The program did not start, or ended by itself. It is not tried again
    /// and again.
    refused: bool,
    doors: Vec<(Place, EndsWithHome)>,
    over: bool,
}

/// One Home's part in the sleep of its computer.
#[derive(Clone)]
pub(crate) struct ComputerSleep {
    tools: Tools,
    /// Where Home itself listens, `address:port`.
    listens: Arc<str>,
    held: Arc<Mutex<Held>>,
    ended: Arc<tokio::sync::Notify>,
    /// One at a time follows the owner's choice, so the last one is right.
    follows: Arc<tokio::sync::Mutex<()>>,
}

impl ComputerSleep {
    pub(crate) fn new(listens: &str) -> Self {
        Self::with(Tools::of_this_system(), listens)
    }

    fn with(tools: Tools, listens: &str) -> Self {
        Self {
            tools,
            listens: listens.into(),
            held: Arc::default(),
            ended: Arc::default(),
            follows: Arc::default(),
        }
    }

    /// Stands for a computer whose own programs do nothing.
    #[cfg(all(test, unix))]
    pub(crate) fn with_a_plain_program() -> Self {
        let tools = Tools {
            stay_awake: Some(Arc::new(|| Command::new("/bin/cat"))),
            announce: None,
            wakes: || Some(true),
        };
        Self::with(tools, "127.0.0.1:8090")
    }

    #[cfg(all(test, unix))]
    pub(crate) fn stays_awake(&self) -> bool {
        self.held().until.is_some()
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Somebody looks at Home from another device right now. The first look
    /// also shows that calls arrive here, so the doors are looked at again: the
    /// program in front of Home may have started after Home.
    pub(crate) fn used_from_elsewhere(&self, home: &Path) {
        let mut held = self.held();
        if held.over || held.refused {
            return;
        }
        if held.until.replace(Instant::now() + LOOK_LASTS).is_none() {
            drop(held);
            tokio::spawn(self.clone().stay_awake());
            let (sleep, home) = (self.clone(), home.to_path_buf());
            tokio::spawn(async move { sleep.follow_the_choice(&home).await });
        }
    }

    fn refuse(&self) {
        let mut held = self.held();
        held.refused = true;
        held.until = None;
    }

    async fn stay_awake(self) {
        let Some(stay_awake) = &self.tools.stay_awake else {
            return self.refuse();
        };
        let mut program = match EndsWithHome::start(stay_awake()) {
            Ok(program) => program,
            Err(error) => {
                tracing::info!(%error, "this system has no way to stay awake for a person");
                return self.refuse();
            }
        };
        loop {
            let mut ended = std::pin::pin!(self.ended.notified());
            ended.as_mut().enable();
            let until = {
                let mut held = self.held();
                match held.until {
                    Some(until) if until > Instant::now() && !held.over => until,
                    _ => {
                        held.until = None;
                        break;
                    }
                }
            };
            tokio::select! {
                () = tokio::time::sleep_until(until) => {}
                () = ended => {}
                _ = program.child.wait() => {
                    tracing::info!("this system does not stay awake for a person");
                    return self.refuse();
                }
            }
        }
        program.end().await;
    }

    /// Opens or closes the doors as the owner's choice says it now. A door
    /// that is right already stays as it is.
    pub(crate) async fn follow_the_choice(&self, home: &Path) {
        let _turn = self.follows.lock().await;
        let mut missing = if wanted(home) && self.tools.announce.is_some() {
            self.doors(home).await
        } else {
            Vec::new()
        };
        let known = std::mem::take(&mut self.held().doors);
        let (mut open, mut closed) = (Vec::new(), Vec::new());
        for (place, door) in known {
            match missing.iter().position(|wanted| *wanted == place) {
                Some(at) => {
                    missing.swap_remove(at);
                    open.push((place, door));
                }
                None => closed.push((place, door)),
            }
        }
        if let Some(announce) = &self.tools.announce {
            for place in missing {
                match EndsWithHome::start(announce(place)) {
                    Ok(door) => open.push((place, door)),
                    Err(error) => tracing::info!(%error, "Home's door is not known at home"),
                }
            }
        }
        {
            let mut held = self.held();
            if held.over {
                closed.append(&mut open);
            }
            held.doors = open;
        }
        for (_, door) in closed {
            door.end().await;
        }
    }

    /// Where a call from another device arrives on this computer: at Home
    /// itself, or at the program in front of it that owns Home's public name.
    async fn doors(&self, home: &Path) -> Vec<Place> {
        let mut doors = Vec::new();
        if let Ok(own) = self.listens.parse::<std::net::SocketAddr>() {
            if !own.ip().is_loopback() {
                doors.push(("_http._tcp", own.port()));
            }
        }
        for port in public_ports(home) {
            if doors.len() < MAX_DOORS
                && doors.iter().all(|(_, known)| *known != port)
                && somebody_listens(port).await
            {
                doors.push(("_https._tcp", port));
            }
        }
        doors
    }

    /// What System shows its owner, in Home's own words.
    pub(crate) async fn view(&self, home: &Path) -> SleepView {
        let on = wanted(home);
        let wakes = tokio::task::spawn_blocking(self.tools.wakes)
            .await
            .unwrap_or_default();
        let calls = if !self.doors(home).await.is_empty() {
            Calls::ArriveHere
        } else if !public_ports(home).is_empty() {
            Calls::ComeThroughAProgram
        } else {
            Calls::OnlyFromHere
        };
        let program = self.tools.stay_awake.as_ref().map(|program| program());
        let stays = program.is_some_and(|it| Path::new(it.as_std().get_program()).exists())
            && !self.held().refused;
        SleepView::of(on, wakes, calls, stays)
    }

    /// Home stops: everything this Home asked of the system is over.
    pub(crate) async fn end(&self) {
        let doors = {
            let mut held = self.held();
            held.over = true;
            std::mem::take(&mut held.doors)
        };
        self.ended.notify_waiters();
        for (_, door) in doors {
            door.end().await;
        }
    }
}

/// How a call from another device comes to this computer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Calls {
    /// At a port of this computer, so a call can wake it.
    ArriveHere,
    /// Home has a public name, but nothing here answers at its port: a program
    /// on this computer fetches the calls, and it sleeps with the computer.
    ComeThroughAProgram,
    OnlyFromHere,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct SleepView {
    pub(crate) label: &'static str,
    pub(crate) message: String,
    pub(crate) on: bool,
    /// A switch without an effect is not shown. One that is on can go off.
    pub(crate) can_change: bool,
}

impl SleepView {
    fn of(on: bool, wakes: Option<bool>, calls: Calls, stays: bool) -> Self {
        let asleep = match (wakes, calls) {
            (Some(true), Calls::ArriveHere) if on => {
                say!("server.it_wakes_up_when_another_device_opens_your")
            }
            (Some(true), Calls::ArriveHere) => {
                say!("server.asleep_it_does_not_answer_switch_this_on_and")
            }
            (Some(true), Calls::ComeThroughAProgram) => {
                say!("server.asleep_it_does_not_answer_it_cannot_be_woken")
            }
            (Some(true), Calls::OnlyFromHere) => {
                say!("server.asleep_it_does_not_answer_it_cannot_be_woken_2")
            }
            (Some(false), _) => {
                say!("server.asleep_it_does_not_answer_this_computer_does")
            }
            (None, _) => say!("server.asleep_it_does_not_answer_until_somebody"),
        };
        let awake = if stays {
            say!("server.while_you_use_your_home_from_another_device")
        } else {
            ""
        };
        let can_change = on || wakes == Some(true) && calls == Calls::ArriveHere;
        Self {
            label: if can_change {
                "Wake this computer from another device"
            } else {
                "When this computer sleeps"
            },
            message: format!("{asleep}{awake}"),
            on,
            can_change,
        }
    }
}

pub(crate) fn wanted(home: &Path) -> bool {
    crate::config_file::read(home)
        .ok()
        .and_then(|config| config.get(WAKE_WHEN_ASKED)?.as_bool())
        .unwrap_or(false)
}

pub(crate) fn choose(home: &Path, on: bool) -> anyhow::Result<()> {
    crate::config_file::update(home, |config| {
        config.insert(WAKE_WHEN_ASKED.into(), toml::Value::Boolean(on));
        Ok(())
    })
}

/// The ports of Home's public names. A name without one stands for `https`.
fn public_ports(home: &Path) -> Vec<u16> {
    let config = crate::config_file::read(home).unwrap_or_default();
    let names = config
        .get("gateway_allowed_hosts")
        .and_then(|v| v.as_array());
    let mut ports = Vec::new();
    for name in names.into_iter().flatten().filter_map(|name| name.as_str()) {
        let Ok(name) = name.parse::<axum::http::uri::Authority>() else {
            continue;
        };
        if !this_computer(name.host()) {
            ports.push(name.port_u16().unwrap_or(443));
        }
    }
    ports
}

/// The names under which only this computer reaches its Home.
pub(crate) fn this_computer(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

async fn somebody_listens(port: u16) -> bool {
    let knock = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port));
    matches!(
        tokio::time::timeout(Duration::from_secs(1), knock).await,
        Ok(Ok(_))
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn tools(stay_awake: Option<Arc<StayAwake>>, announce: Option<Arc<Announce>>) -> Tools {
        Tools {
            stay_awake,
            announce,
            wakes: || Some(true),
        }
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    /// Stands for the program that makes a door known: it writes down which
    /// door it is, and stays until it is stopped.
    fn writes_doors_to(log: &Path) -> Option<Arc<Announce>> {
        let script = format!(
            "echo \"$1 $2 $$\" >> '{}'; exec /bin/sleep 600",
            log.display()
        );
        Some(Arc::new(move |(kind, port): Place| {
            let port = port.to_string();
            until_the_line_is_cut(&["/bin/sh", "-c", &script, "sh", kind, &port])
        }))
    }

    async fn until(what: &str, mut check: impl FnMut() -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !check() {
            assert!(std::time::Instant::now() < end, "{what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn lines(path: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn the_system_says_whether_it_wakes_when_asked() {
        let desk = "Currently in use:\n standby              0\n womp                 1\n sleep   0 (sleep prevented by x)\n";
        assert_eq!(wakes_when_asked(desk), Some(true));
        assert_eq!(wakes_when_asked(&desk.replace("1", "0")), Some(false));
        assert_eq!(wakes_when_asked(" sleep 1\n"), None);
        assert_eq!(wakes_when_asked(""), None);
    }

    #[tokio::test]
    async fn a_look_from_elsewhere_keeps_the_computer_awake_once_and_not_for_ever() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let script = format!(
            "echo on >> '{0}'; /bin/cat; echo off >> '{0}'",
            log.display()
        );
        let stay: Arc<StayAwake> = Arc::new(move || shell(&script));
        let sleep = ComputerSleep::with(tools(Some(stay), None), "127.0.0.1:8090");
        for _ in 0..5 {
            sleep.used_from_elsewhere(dir.path());
        }
        until("the program runs", || !lines(&log).is_empty()).await;
        assert_eq!(lines(&log), ["on"], "one program for all looks");
        // The time after the last look is over.
        sleep.held().until = Some(Instant::now());
        sleep.ended.notify_waiters();
        until("the program ended by itself", || lines(&log).len() == 2).await;
        until("nothing is held", || sleep.held().until.is_none()).await;
        // The next look holds it again, and Home's end lets go.
        sleep.used_from_elsewhere(dir.path());
        until("it runs again", || lines(&log).len() == 3).await;
        sleep.end().await;
        until("Home's end lets go", || lines(&log).len() == 4).await;
        sleep.used_from_elsewhere(dir.path());
        assert!(sleep.held().until.is_none(), "nothing begins after the end");
    }

    #[tokio::test]
    async fn a_system_that_does_not_stay_awake_is_asked_once_and_promises_nothing() {
        let home = tempfile::tempdir().unwrap();
        // A system without one, one that is not there, and one that ends at once.
        for (program, promised) in [
            (None, false),
            (
                Some(Arc::new(|| Command::new("/nowhere/stay-awake")) as Arc<StayAwake>),
                false,
            ),
            (Some(Arc::new(|| shell("exit 1"))), true),
        ] {
            let sleep = ComputerSleep::with(tools(program, None), "127.0.0.1:8090");
            let promises = |view: SleepView| view.message.contains("does not fall asleep");
            assert_eq!(promises(sleep.view(home.path()).await), promised);
            sleep.used_from_elsewhere(home.path());
            until("the refusal is kept", || sleep.held().refused).await;
            sleep.used_from_elsewhere(home.path());
            assert!(sleep.held().until.is_none());
            assert!(!promises(sleep.view(home.path()).await));
        }
    }

    #[tokio::test]
    async fn doors_open_only_with_the_owners_yes_and_close_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let log = dir.path().join("log");
        let front = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = front.local_addr().unwrap().port();
        let shut = {
            let shut = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            shut.local_addr().unwrap().port()
        };
        std::fs::write(
            home.join("config.toml"),
            format!("gateway_allowed_hosts = ['home.example.com:{port}', 'other.example.com:{shut}', 'localhost:1']"),
        )
        .unwrap();
        let sleep = ComputerSleep::with(tools(None, writes_doors_to(&log)), "127.0.0.1:8090");
        sleep.follow_the_choice(&home).await;
        assert!(sleep.held().doors.is_empty(), "off is how Home begins");
        let view = sleep.view(&home).await;
        assert!(!view.on && view.can_change, "{view:?}");

        choose(&home, true).unwrap();
        sleep.follow_the_choice(&home).await;
        until("the door is known", || lines(&log).len() == 1).await;
        let door = lines(&log).remove(0);
        let pid = door
            .strip_prefix(&format!("_https._tcp {port} "))
            .unwrap()
            .parse::<i32>()
            .unwrap();
        // SAFETY: signal 0 only asks whether the process of this test is there.
        let runs = || unsafe { libc::kill(pid, 0) == 0 };
        assert!(runs());
        assert!(sleep.view(&home).await.on);

        choose(&home, false).unwrap();
        sleep.follow_the_choice(&home).await;
        until("the door is closed", || !runs()).await;
        assert_eq!(lines(&log).len(), 1);
        let kept = crate::config_file::read(&home).unwrap();
        assert!(kept.contains_key("gateway_allowed_hosts"));
    }

    /// The program in front of Home may start after Home. The first look from
    /// another device came through it, so Home looks for its door again.
    #[tokio::test]
    async fn a_door_that_opens_later_is_known_with_the_next_look() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let log = dir.path().join("log");
        let front = tokio::net::TcpSocket::new_v4().unwrap();
        front.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = front.local_addr().unwrap().port();
        std::fs::write(
            home.join("config.toml"),
            format!("gateway_allowed_hosts = ['home.example.com:{port}']\nwake_when_asked = true"),
        )
        .unwrap();
        let sleep = ComputerSleep::with(tools(None, writes_doors_to(&log)), "127.0.0.1:8090");
        sleep.follow_the_choice(&home).await;
        assert!(sleep.held().doors.is_empty(), "nobody answers there yet");
        let view = sleep.view(&home).await;
        assert!(view.message.contains("a program that sleeps"), "{view:?}");
        let _front = front.listen(8).unwrap();
        sleep.used_from_elsewhere(&home);
        until("the door is known", || lines(&log).len() == 1).await;
        until("the door is held", || sleep.held().doors.len() == 1).await;
        let first = sleep.held().doors[0].1.child.id();
        // A door that is right stays the same one.
        sleep.follow_the_choice(&home).await;
        assert_eq!(sleep.held().doors[0].1.child.id(), first);
        assert_eq!(lines(&log).len(), 1);
        sleep.end().await;
        assert!(sleep.held().doors.is_empty());
        sleep.follow_the_choice(&home).await;
        assert!(
            sleep.held().doors.is_empty(),
            "nothing opens after Home's end"
        );
    }

    #[tokio::test]
    async fn a_home_that_listens_for_others_is_a_door_itself() {
        let home = tempfile::tempdir().unwrap();
        for (listens, doors) in [
            ("0.0.0.0:8090", vec![("_http._tcp", 8090)]),
            ("192.168.42.20:80", vec![("_http._tcp", 80)]),
            ("127.0.0.1:8090", vec![]),
            ("[::1]:8090", vec![]),
        ] {
            let sleep = ComputerSleep::with(tools(None, None), listens);
            assert_eq!(sleep.doors(home.path()).await, doors, "{listens}");
        }
    }

    #[test]
    fn system_offers_a_switch_only_where_it_does_something() {
        for on in [false, true] {
            for wakes in [None, Some(false), Some(true)] {
                for calls in [
                    Calls::ArriveHere,
                    Calls::ComeThroughAProgram,
                    Calls::OnlyFromHere,
                ] {
                    for stays in [false, true] {
                        let view = SleepView::of(on, wakes, calls, stays);
                        let works = wakes == Some(true) && calls == Calls::ArriveHere;
                        assert_eq!(view.can_change, on || works);
                        assert_eq!(view.message.contains("by itself"), stays);
                        assert_eq!(view.message.starts_with("It wakes up"), on && works);
                        let said = format!("{} {}", view.label, view.message).to_lowercase();
                        for word in ["internet", "network", "carrier", "did:"] {
                            assert!(!said.contains(word), "{said}");
                        }
                    }
                }
            }
        }
    }
}
