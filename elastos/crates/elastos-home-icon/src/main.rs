#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    unix::main()
}

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::mpsc::{channel, Sender};
    use std::time::Duration;

    use elastos_home_icon::engine::{Address, Ask, Board, End, Engine, Event, State};
    use elastos_home_icon::page::{self, Page};
    use elastos_home_icon::place::{installation, me, Installation, Place, HOME_URL, PART};
    use elastos_home_icon::system::{self, QUIET};

    const VERSION: &str = match option_env!("ELASTOS_RELEASE_VERSION") {
        Some(version) => version,
        None => env!("CARGO_PKG_VERSION"),
    };
    /// Set when this program gave its place to the newer one inside Home.
    const OPENED: &str = "ELASTOS_HOME_ICON_OPENED";
    const TAKE_OVER: &str = "--take-over";
    const HELP: &str = "ElastOS Home: starts, shows, stops and removes your Home.

Usage: elastos-home-icon [--quiet | --page | --stop | --quit | --remove | --version]

  (nothing)   Open Home. If it is not installed yet, open the page that installs it
  --quiet     Start Home and open no page, as at sign-in
  --page      Open the page that says whether Home runs
  --stop      Stop Home
  --quit      Stop Home and end this program
  --remove    Open the question whether Home shall be removed
  --version   Print the version
";

    fn first(word: Option<&str>) -> Option<(Ask, serde_json::Value)> {
        let (ask, name) = match word {
            None => (Ask::Open, "open"),
            Some(QUIET) => (Ask::Start, "start"),
            Some("--page") => (Ask::Page, "page"),
            Some("--stop") => (Ask::Stop, "stop"),
            Some("--quit") => (Ask::Quit, "quit"),
            Some("--remove") => (Ask::AskRemove, "ask-remove"),
            Some(_) => return None,
        };
        Some((ask, serde_json::json!({ "do": name })))
    }

    pub fn main() -> ExitCode {
        let mut words = std::env::args().skip(1);
        // Older Macs add a number of the opened app.
        let word = words.find(|word| !word.starts_with("-psn_"));
        match word.as_deref() {
            Some("--version") => {
                println!("{PART} {VERSION}");
                return ExitCode::SUCCESS;
            }
            Some("--help" | "-h") => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
        let Some((ask, pressed)) = first(word.as_deref()) else {
            eprint!("{HELP}");
            return ExitCode::from(2);
        };
        match run(word.as_deref(), ask, &pressed) {
            Ok(code) => code,
            Err(why) => {
                eprintln!("{why}");
                ExitCode::FAILURE
            }
        }
    }

    fn run(word: Option<&str>, ask: Ask, pressed: &serde_json::Value) -> Result<ExitCode, String> {
        let opened = std::env::var_os(OPENED).map(PathBuf::from);
        let exe = match &opened {
            Some(exe) => exe.clone(),
            None => std::env::current_exe().map_err(|error| error.to_string())?,
        };
        let place = Place::of_this_person(exe)?;
        if opened.is_none() {
            give_way_to_newer(&place);
        }
        let quiet = word == Some(QUIET);
        if quiet && installation(&place) == Installation::None {
            // Home was removed with its command; the entry for sign-in goes too.
            let _ = system::start_with_computer(&place, false);
            return Ok(ExitCode::SUCCESS);
        }
        place.make_own().map_err(|error| error.to_string())?;
        let Some(lock) = alone(&place)? else {
            // It runs already. At sign-in there is nothing to add.
            return match quiet {
                true => Ok(ExitCode::SUCCESS),
                false => tell(&place, pressed).map(|()| ExitCode::SUCCESS),
            };
        };
        serve(place, ask, lock)
    }

    /// Home's update renews this program as a part of Home, and gives the
    /// older one back when the update did not work. So the one inside Home has
    /// the word whenever it is newer than the one that was opened.
    fn give_way_to_newer(place: &Place) {
        let inside = place.data.join("bin").join(PART);
        let Ok(found) = fs::symlink_metadata(&inside) else {
            return;
        };
        if !found.is_file() || found.uid() != me() || found.mode() & 0o022 != 0 {
            return;
        }
        let Ok(said) = Command::new(&inside)
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return;
        };
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        let newer = said
            .trim()
            .strip_prefix(PART)
            .is_some_and(|version| rank(version.trim()) > rank(VERSION));
        if newer {
            // Comes back only when it cannot start; then this one goes on.
            let _ = Command::new(&inside)
                .args(std::env::args_os().skip(1))
                .env(OPENED, &place.exe)
                .exec();
        }
    }

    /// `3.1.0-rc.2` as numbers that can be compared; a finished version is
    /// above its own candidates.
    fn rank(version: &str) -> Option<([u64; 3], u8, u64)> {
        let version = version.split('+').next()?;
        let (core, stage) = version.split_once('-').unwrap_or((version, ""));
        let mut core = core.split('.').map(|part| part.parse().ok());
        let core = [core.next()??, core.next()??, core.next()??];
        let (stage, count) = stage.split_once('.').unwrap_or((stage, "0"));
        let stage = match stage {
            "" => 3,
            "rc" => 2,
            "beta" => 1,
            _ => 0,
        };
        Some((core, stage, count.parse().ok()?))
    }

    /// One of these programs for each person. The lock ends with the program.
    fn alone(place: &Place) -> Result<Option<fs::File>, String> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(place.own.join("lock"))
            .map_err(|error| error.to_string())?;
        // SAFETY: the descriptor belongs to `file`.
        let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        Ok(free.then_some(file))
    }

    /// Gives the press to the program that runs. It may have started a moment
    /// ago and still be opening its door.
    fn tell(place: &Place, pressed: &serde_json::Value) -> Result<(), String> {
        let mut last = String::new();
        for _ in 0..50 {
            match page::tell(place, pressed) {
                Ok(()) => return Ok(()),
                Err(why) => last = why,
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(last)
    }

    fn serve(place: Place, ask: Ask, lock: fs::File) -> Result<ExitCode, String> {
        let (events, taken) = channel();
        let board = Board::default();
        let page = Page::serve(&place, board.clone(), events.clone()).map_err(|e| e.to_string())?;
        ends_in_order(events.clone());
        let log = place.log();
        let engine = Engine {
            place: place.clone(),
            board: board.clone(),
            events: events.clone(),
            first: Some(ask),
            state: if std::env::args()
                .skip(1)
                .filter(|arg| !arg.starts_with("-psn_"))
                .eq([QUIET, TAKE_OVER])
            {
                State::taking_over()
            } else {
                State::default()
            },
            open: Box::new({
                let page = std::sync::Arc::new(page);
                move |address| {
                    let target = match address {
                        Address::Home => Ok(HOME_URL.to_owned()),
                        Address::Own(name) => page.address(name),
                        Address::Log => Ok(log.to_string_lossy().into_owned()),
                        Address::Closed => {
                            page.close();
                            return;
                        }
                        Address::Stays => {
                            #[cfg(target_os = "macos")]
                            elastos_home_icon::mac::stays();
                            return;
                        }
                    };
                    // A browser can keep its opener alive until the last tab closes.
                    let log_file = matches!(address, Address::Log);
                    std::thread::spawn(move || {
                        if let Err(error) = target.and_then(|to| system::open(&to)) {
                            eprintln!("open: {error}");
                            system::open_failed(log_file);
                        }
                    });
                }
            }),
        };
        let work = move || {
            let end = engine.run(taken);
            // Free for the next one at once, whatever this process has just started.
            // SAFETY: the descriptor belongs to `lock`.
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) };
            if let End::HandOver(new) = end {
                if let Err(error) = hand_over(&new) {
                    eprintln!("the program at its new place did not start: {error}");
                }
            }
        };
        #[cfg(target_os = "macos")]
        {
            // The menu bar needs the main thread; the engine ends the program.
            std::thread::spawn(move || {
                work();
                elastos_home_icon::mac::ends();
            });
            elastos_home_icon::mac::show(board, events)
        }
        #[cfg(not(target_os = "macos"))]
        {
            std::thread::spawn(move || {
                // A desktop without a tray has the icon's own menu and the page.
                if let Err(error) = elastos_home_icon::linux::show(&place, board, events) {
                    eprintln!("tray: {error}");
                }
            });
            work();
            Ok(ExitCode::SUCCESS)
        }
    }

    /// The program at its lasting place takes over. Home goes on meanwhile.
    fn hand_over(new: &Path) -> std::io::Result<()> {
        // An app is opened by the system, which then knows it under its name.
        let app = new
            .ancestors()
            .find(|path| path.extension().is_some_and(|end| end == "app"));
        let mut command = match app {
            Some(app) => {
                let mut open = Command::new("/usr/bin/open");
                open.arg("-n").arg(app).arg("--args");
                open
            }
            None => Command::new(new),
        };
        command
            .arg(QUIET)
            .arg(TAKE_OVER)
            .env_remove(OPENED)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(drop)
    }

    static WAKE: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn told_to_end(_: libc::c_int) {
        let wake = WAKE.load(Ordering::Relaxed);
        // SAFETY: `write` may be called here, and the byte is there.
        unsafe { libc::write(wake, [0_u8].as_ptr().cast(), 1) };
    }

    /// The end of the session and an orderly stop from outside: Home puts
    /// everything away first.
    fn ends_in_order(events: Sender<Event>) {
        use std::io::Read;
        let Ok((mut wake, waker)) = std::io::pipe() else {
            return;
        };
        WAKE.store(waker.as_raw_fd(), Ordering::Relaxed);
        std::mem::forget(waker);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let action = told_to_end as extern "C" fn(libc::c_int) as libc::sighandler_t;
            // SAFETY: the action only writes one byte to an open pipe.
            unsafe { libc::signal(signal, action) };
        }
        std::thread::spawn(move || {
            while wake.read_exact(&mut [0]).is_ok() {
                let _ = events.send(Event::Ask(Ask::Quit));
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_newer_part_of_home_has_the_word() {
            let order = [
                "3.0.9",
                "3.1.0-alpha.9",
                "3.1.0-beta.1",
                "3.1.0-rc.1",
                "3.1.0-rc.10",
                "3.1.0",
                "3.1.10",
                "4.0.0",
            ];
            for pair in order.windows(2) {
                assert!(rank(pair[0]).unwrap() < rank(pair[1]).unwrap(), "{pair:?}");
            }
            assert_eq!(rank("3.1.0+a"), rank("3.1.0"));
            for unknown in ["", "3.1", "x", "3.1.0-rc.x"] {
                assert_eq!(rank(unknown), None);
                assert!(rank(unknown) <= rank(VERSION));
            }
        }

        #[test]
        fn every_word_of_the_command_is_known_to_the_running_program() {
            for word in [
                None,
                Some(QUIET),
                Some("--page"),
                Some("--stop"),
                Some("--quit"),
                Some("--remove"),
            ] {
                assert!(first(word).is_some());
                assert!(word.is_none_or(|word| HELP.contains(word)));
            }
            assert_eq!(first(Some("--delete")), None);
        }
    }
}
