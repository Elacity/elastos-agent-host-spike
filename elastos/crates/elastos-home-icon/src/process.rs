//! Which running program is this person's Home, and its orderly stop. Home
//! writes down its number together with its birth as the system counts it, so
//! a number that another program got later is never taken for Home. The name of
//! its file does not help: Home runs from a copy that it has checked. A
//! program is looked at again directly before each signal.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use elastos_common::process_identity::process_identity;

use crate::place::{me, read_at_most, Place};

/// Home closes its keys, files and helpers in order, which can take its
/// controller 12 seconds. Force before that would skip the closing.
const IN_ORDER: Duration = Duration::from_secs(20);
const BY_FORCE: Duration = Duration::from_secs(2);
/// A helper of Home can end a moment after Home.
const HELPERS: Duration = Duration::from_secs(5);
const LOOK_AGAIN: Duration = Duration::from_millis(100);
const RECORDS: [&str; 3] = [
    "gateway-runtime-coords.json",
    "home-runtime-coords.json",
    "runtime-coords.json",
];
/// What a program of Home that shows its page was asked to do.
const WORDS: [&str; 4] = ["home", "gateway", "serve", "room open"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub pid: i32,
    parent: i32,
    pub birth: String,
    pub command: String,
}

fn ps(args: &[&str]) -> Option<String> {
    let output = Command::new("/bin/ps")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn born(pid: i32) -> Option<String> {
    process_identity(u32::try_from(pid).ok()?).ok()?
}

/// A living program of this account. A dead one that nobody has collected yet
/// does not count.
pub fn look(pid: i32) -> Option<Seen> {
    if pid <= 1 {
        return None;
    }
    let birth = born(pid)?;
    let pid_text = pid.to_string();
    let mut args = vec!["-ww", "-p", &pid_text];
    for field in ["uid=", "ppid=", "stat=", "command="] {
        args.extend(["-o", field]);
    }
    let line = ps(&args)?;
    let mut rest = line.trim();
    let mut parts = Vec::new();
    for _ in 0..3 {
        let (part, after) = rest.split_once(char::is_whitespace)?;
        parts.push(part);
        rest = after.trim_start();
    }
    let mine = parts[0].parse() == Ok(me()) && !parts[2].starts_with('Z');
    // All of this was one and the same program.
    (mine && born(pid).as_ref() == Some(&birth)).then(|| Seen {
        pid,
        parent: parts[1].parse().unwrap_or(0),
        birth,
        command: rest.to_owned(),
    })
}

/// Whether the same program still lives, without a longer look.
pub fn there(seen: &Seen) -> bool {
    born(seen.pid).as_ref() == Some(&seen.birth)
}

/// The words after the program's own name, which can hold spaces.
fn asked(command: &str) -> bool {
    WORDS.iter().any(|word| {
        let word = format!(" {word}");
        command.ends_with(&word) || command.contains(&(word + " "))
    })
}

/// A Home from before it wrote down its birth starts from its own file.
fn runs(command: &str, program: &Path) -> bool {
    let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    [program, &real].iter().any(|program| {
        command
            .strip_prefix(&*program.to_string_lossy())
            .is_some_and(|rest| WORDS.iter().any(|word| asked_first(rest, word)))
    })
}

fn asked_first(rest: &str, word: &str) -> bool {
    rest.strip_prefix(' ')
        .and_then(|rest| rest.strip_prefix(word))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

fn is_controller(place: &Place, seen: &Seen) -> bool {
    let data = std::fs::canonicalize(&place.data).unwrap_or_else(|_| place.data.clone());
    [&data, &place.data].iter().any(|data| {
        let receipt = data.join("update-controller/receipt.json");
        let words = format!(" __update-controller --receipt {}", receipt.display());
        seen.command.ends_with(&words)
    })
}

fn json(file: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&read_at_most(file, 1 << 18).ok()?).ok()
}

/// The programs of a running Home: itself, and the one above it that renews it
/// and would start it again. While Home starts or renews itself, only the
/// second one is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    pub home: Option<Seen>,
    pub controller: Option<Seen>,
    /// Home has served its page.
    pub open: bool,
}

/// What Home's updater says about itself, while it runs.
pub fn updater(place: &Place) -> Option<(serde_json::Value, Seen)> {
    let status = json(&place.data.join("update-controller/status.json"))?;
    let seen = look(i32::try_from(status["controller_pid"].as_i64()?).ok()?)?;
    let same = status["controller_start"].as_str() == Some(seen.birth.as_str());
    (same && is_controller(place, &seen)).then_some((status, seen))
}

/// The controller retires its status on orderly exit. Only the record of the
/// same verified controller, after it has gone, can count as a crash.
pub(crate) fn ended_badly(place: &Place, controller: &Seen) -> bool {
    elastos_common::process_identity::has_ended(controller.pid as u32)
        && json(&place.data.join("update-controller/status.json")).is_some_and(|status| {
            status["controller_pid"] == controller.pid
                && status["controller_start"].as_str() == Some(controller.birth.as_str())
        })
}

/// Home publishes its address before its browser service starts. A failed
/// request leaves the process visible so the icon can retry or stop it.
fn page_ready(url: &str) -> bool {
    use std::io::Read;

    let local = ["http://localhost:", "http://127.0.0.1:", "http://[::1]:"]
        .iter()
        .any(|host| {
            url.strip_prefix(host)
                .and_then(|rest| rest.strip_suffix("/home/"))
                .is_some_and(|port| port.parse::<u16>().is_ok_and(|n| n != 0))
        });
    local
        && ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .redirects(0)
            .timeout(Duration::from_millis(500))
            .build()
            .get(url)
            .call()
            .is_ok_and(|page| {
                page.status() == 200
                    && page.content_type() == "text/html"
                    && page.into_reader().read_exact(&mut [0]).is_ok()
            })
}

/// Home's own record of itself, checked against the program that it names.
pub fn running(place: &Place) -> Option<Running> {
    let recorded = RECORDS.iter().find_map(|name| {
        let record = json(&place.data.join(name))?;
        let home = look(i32::try_from(record["pid"].as_i64()?).ok()?)?;
        let known = match record["process_start"].as_str().unwrap_or_default() {
            "" => runs(&home.command, &place.program()),
            birth => birth == home.birth && asked(&home.command),
        };
        if !known {
            return None;
        }
        let open = record["home_url"].as_str().is_some_and(page_ready);
        Some((home, open))
    });
    let controller = updater(place).map(|(_, seen)| seen).or_else(|| {
        let above = look(recorded.as_ref()?.0.parent)?;
        is_controller(place, &above).then_some(above)
    });
    let (home, open) = recorded.map_or((None, false), |(home, open)| (Some(home), open));
    (home.is_some() || controller.is_some()).then_some(Running {
        home,
        controller,
        open,
    })
}

fn gone_within(seen: &Seen, time: Duration, collect: &mut dyn FnMut()) -> bool {
    let start = Instant::now();
    loop {
        collect();
        if look(seen.pid).is_none_or(|now| now.birth != seen.birth) {
            return true;
        }
        if start.elapsed() > time {
            return false;
        }
        std::thread::sleep(LOOK_AGAIN);
    }
}

/// Asks one program to end in order, and ends it by force only after the time
/// that Home needs. `collect` takes the result of a child of this program.
pub fn end(seen: &Seen, collect: &mut dyn FnMut()) -> Result<(), String> {
    for (signal, time) in [(libc::SIGTERM, IN_ORDER), (libc::SIGKILL, BY_FORCE)] {
        collect();
        // Home's first process becomes its controller under the same number
        // and with the same birth.
        if look(seen.pid).is_none_or(|now| now.birth != seen.birth) {
            return Ok(());
        }
        // SAFETY: one positive process number, looked at just now.
        unsafe { libc::kill(seen.pid, signal) };
        if gone_within(seen, time, collect) {
            return Ok(());
        }
    }
    Err(format!("program {} did not end", seen.pid))
}

/// Stops Home: the controller first, so that it does not start Home again.
pub fn stop(place: &Place, collect: &mut dyn FnMut()) -> Result<(), String> {
    for _ in 0..3 {
        let Some(found) = running(place) else {
            return Ok(());
        };
        for seen in found.controller.iter().chain(&found.home) {
            end(seen, collect)?;
        }
    }
    match running(place) {
        None => Ok(()),
        Some(_) => Err("Home was started again by another program".into()),
    }
}

/// The file that a running program was started from.
#[cfg(target_os = "linux")]
fn file_of(pid: i32) -> Option<PathBuf> {
    let file = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let text = file.to_string_lossy();
    Some(text.strip_suffix(" (deleted)").unwrap_or(&text).into())
}

#[cfg(target_os = "macos")]
fn file_of(pid: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut path = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `path` is writable and as long as the call is told.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
    Some(std::ffi::OsString::from_vec(path).into())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn file_of(_: i32) -> Option<PathBuf> {
    None
}

/// Whether another program of this account still runs from Home's files.
pub fn in_use(place: &Place) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let (program, data) = (real(&place.program()), real(&place.data));
    let (owner, own) = (me().to_string(), std::process::id().to_string());
    let used = || {
        ps(&["-u", &owner, "-o", "pid="]).is_none_or(|all| {
            let others = all.split_whitespace().filter(|pid| **pid != own);
            others
                .filter_map(|pid| file_of(pid.parse().ok()?))
                .any(|file| file == program || file.starts_with(&data))
        })
    };
    let start = Instant::now();
    while used() {
        if start.elapsed() > HELPERS {
            return true;
        }
        std::thread::sleep(LOOK_AGAIN);
    }
    false
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::place::write_whole;
    use std::process::Child;

    #[test]
    fn a_recorded_address_alone_does_not_make_home_ready() {
        assert!(!page_ready("http://127.0.0.1:0/home/"));
    }

    #[test]
    fn a_live_home_waits_for_its_page_to_answer_successfully() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let starting = place.data.join("page-starting");
        std::fs::write(&starting, "").unwrap();
        let mut child = start(&place);
        let found = wait_for(|| running(&place).filter(|found| found.home.is_some()));
        assert!(!found.open);
        std::fs::remove_file(starting).unwrap();
        assert_eq!(open(&place).home, found.home);
        stop(&place, &mut || drop(child.try_wait())).unwrap();
        child.wait().unwrap();
    }

    /// The example `fake_home`, which `cargo test` builds beside the tests.
    /// Its name ends in a number there, so the newest one is of this build.
    pub fn fake_program() -> PathBuf {
        let tests = std::env::current_exe().unwrap();
        let beside = tests.parent().unwrap().with_file_name("examples");
        std::fs::read_dir(beside)
            .expect("run cargo test without --lib: it builds the example")
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name.starts_with("fake_home") && !name.contains('.')
            })
            .max_by_key(|path| path.metadata().unwrap().modified().unwrap())
            .expect("run cargo test without --lib: it builds the example")
    }

    pub fn fake_home(root: &Path) -> Place {
        let mut place = Place::under(root.to_path_buf(), |_| None, root.join("icon"));
        place.exe = place.own.join(crate::place::PART);
        std::fs::create_dir_all(place.data.join("capsules/home")).unwrap();
        write_whole(&place.data.join("components.json"), b"{}", 0o644).unwrap();
        let program = std::fs::read(fake_program()).unwrap();
        write_whole(&place.program(), &program, 0o755).unwrap();
        place
    }

    pub fn said(place: &Place) -> Vec<String> {
        let said = std::fs::read_to_string(place.data.join("said")).unwrap_or_default();
        said.lines().map(str::to_owned).collect()
    }

    /// Home as its command starts it.
    pub fn start(place: &Place) -> Child {
        let mut command = Command::new(place.program());
        command
            .args(["home", "--browser", "--no-open"])
            .env("HOME", &place.home)
            .stdin(Stdio::null());
        crate::system::spawn_fresh(&mut command).unwrap()
    }

    #[track_caller]
    pub fn wait_for<T>(mut found: impl FnMut() -> Option<T>) -> T {
        for _ in 0..600 {
            if let Some(found) = found() {
                return found;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("it did not come");
    }

    fn open(place: &Place) -> Running {
        wait_for(|| running(place).filter(|found| found.open))
    }

    #[test]
    fn home_is_ready_only_when_its_page_answers() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let starting = place.data.join("page-starting");
        std::fs::write(&starting, "").unwrap();
        let mut child = start(&place);
        let before = wait_for(|| running(&place).filter(|found| found.home.is_some()));
        std::fs::remove_file(starting).unwrap();
        let after = open(&place);
        stop(&place, &mut || drop(child.try_wait())).unwrap();
        assert!(!before.open);
        assert_eq!(before.home, after.home);
    }

    #[test]
    fn home_ends_in_order_and_its_controller_first() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        assert_eq!(running(&place), None);
        let mut child = start(&place);
        let found = open(&place);
        // They run from checked copies, so their commands do not name a file.
        let (home, controller) = (found.home.unwrap(), found.controller.unwrap());
        assert_eq!(controller.pid, child.id() as i32);
        for seen in [&home, &controller] {
            assert!(seen.command.starts_with("/proc/self/fd/"), "{seen:?}");
        }
        assert!(in_use(&place));
        stop(&place, &mut || drop(child.try_wait())).unwrap();
        assert_eq!(running(&place), None);
        assert_eq!(look(home.pid), None);
        assert_eq!(
            said(&place),
            [
                "home --browser --no-open",
                "controller asked",
                "home ended",
                "controller ended"
            ]
        );
        assert!(!in_use(&place));
    }

    #[test]
    fn a_home_without_its_birth_in_the_record_is_known_by_its_file() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        std::fs::write(place.data.join("older"), "").unwrap();
        let mut child = start(&place);
        let found = open(&place);
        let program = place.program().display().to_string();
        assert!(found.home.unwrap().command.starts_with(&program));
        assert_eq!(found.controller.unwrap().pid, child.id() as i32);
        stop(&place, &mut || drop(child.try_wait())).unwrap();
        assert_eq!(said(&place).last().unwrap(), "controller ended");
    }

    #[test]
    fn a_home_that_is_still_starting_or_renewing_itself_is_there() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        std::fs::write(place.data.join("slow"), "").unwrap();
        let mut child = start(&place);
        let found = wait_for(|| running(&place));
        assert_eq!((found.home, found.open), (None, false));
        assert_eq!(found.controller.unwrap().pid, child.id() as i32);
        stop(&place, &mut || drop(child.try_wait())).unwrap();
        assert_eq!(running(&place), None);
    }

    #[test]
    fn a_record_that_names_another_program_stops_nothing() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let mut other = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let pid = i64::from(other.id());
        let birth = born(other.id() as i32).unwrap();
        for (pid, birth) in [
            (pid, ""),
            (pid, birth.as_str()),
            (1, ""),
            (0, ""),
            (-1, ""),
            (i64::MAX, ""),
        ] {
            let record = serde_json::json!({
                "pid": pid, "process_start": birth, "home_url": "http://localhost:8090/home/"});
            let status = serde_json::json!({"controller_pid": pid, "controller_start": birth});
            for (name, text) in [
                ("gateway-runtime-coords.json", record),
                ("update-controller/status.json", status),
            ] {
                write_whole(&place.data.join(name), text.to_string().as_bytes(), 0o600).unwrap();
            }
            assert_eq!(running(&place), None, "{pid}");
            stop(&place, &mut || {}).unwrap();
        }
        assert!(
            other.try_wait().unwrap().is_none(),
            "another program was stopped"
        );
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[test]
    fn a_number_that_another_program_got_later_is_not_home() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let mut child = start(&place);
        let home = wait_for(|| running(&place)?.home);
        let path = place.data.join("gateway-runtime-coords.json");
        let good = std::fs::read_to_string(&path).unwrap();
        assert!(good.contains(&home.birth));
        let earlier = good.replace(&home.birth, "linux:earlier:1");
        write_whole(&path, earlier.as_bytes(), 0o600).unwrap();
        assert_eq!(running(&place).unwrap().home, None);
        write_whole(&path, good.as_bytes(), 0o600).unwrap();
        stop(&place, &mut || drop(child.try_wait())).unwrap();
        assert_eq!(look(home.pid), None);
    }

    #[test]
    fn the_words_and_times_are_those_of_the_installer() {
        let script = include_str!("../../../../scripts/install.sh");
        assert!(script.contains(r#"PREFIXES = ("serve", "gateway", "room open", "home")"#));
        assert!(asked("/a b/copy home --browser") && asked("x gateway") && asked("x room open a"));
        assert!(!asked("/a home-x/copy setup") && !asked("home"));
        assert!(script.contains("((signal.SIGTERM, 200), (signal.SIGKILL, 20))"));
        for name in RECORDS {
            assert!(script.contains(&format!("\"{name}\"")), "{name}");
        }
    }
}
