//! Stands in for Home's program in the tests of the icon: the same commands,
//! the same records and the same order, without Home. `said` in its data
//! folder keeps what it was asked. Files in that folder change its answers.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static ASKED: AtomicBool = AtomicBool::new(false);
/// Home runs from a checked copy, so its command names no file of its own.
const COPIES: [&str; 2] = ["/proc/self/fd/11", "/proc/self/fd/12"];

extern "C" fn asked(_: libc::c_int) {
    ASKED.store(true, Ordering::SeqCst);
}

fn data() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/elastos")
    } else {
        home.join(".local/share/elastos")
    }
}

fn say(line: &str) {
    let mut said = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data().join("said"))
        .unwrap();
    writeln!(said, "{line}").unwrap();
}

/// A file named after a command makes it fail with the file's text.
fn may_fail(command: &str) {
    if let Ok(reason) = fs::read_to_string(data().join(format!("fail-{command}"))) {
        eprintln!("Error: {}", reason.trim());
        exit(1);
    }
}

/// Beside the program while an installation is not finished.
fn journal(program: &str) -> PathBuf {
    Path::new(program).with_file_name(".elastos.update-journal.json")
}

fn listen() {
    let action = asked as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the action only sets a flag.
    unsafe { libc::signal(libc::SIGTERM, action) };
}

/// An older Home names its own files, and writes down no birth.
fn older() -> bool {
    data().join("older").exists()
}

fn born() -> String {
    let own = elastos_common::process_identity::process_identity(std::process::id());
    own.unwrap().unwrap()
}

/// Asked to end, or left alone: the test is over and its folder is gone.
fn over() -> bool {
    ASKED.load(Ordering::SeqCst) || !data().exists()
}

fn whole(path: &Path, text: &serde_json::Value) {
    let fresh = path.with_extension("new");
    fs::write(&fresh, text.to_string()).unwrap();
    fs::rename(&fresh, path).unwrap();
}

/// Each unit test has its own port, and the browser journey uses Home's usual one. The
/// record can appear before the page is ready.
fn page() -> String {
    let port = std::env::var("FAKE_HOME_PORT").map_or(0, |port| port.parse::<u16>().unwrap());
    let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let url = format!("http://{}/home/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let home = lines
                .next()
                .is_some_and(|line| line.starts_with("GET /home/ "));
            for line in lines {
                if line.is_empty() {
                    break;
                }
            }
            let status = if home && !data().join("page-starting").exists() {
                "200 OK"
            } else {
                "503 Unavailable"
            };
            let body = "<title>Home</title>Home itself";
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    url
}

fn host() {
    listen();
    // SAFETY: takes nothing and cannot fail.
    let above = unsafe { libc::getppid() };
    let record = data().join("gateway-runtime-coords.json");
    let mut text = serde_json::json!({
        "pid": std::process::id(), "home_url": page()
    });
    if !older() {
        text["process_start"] = born().into();
    }
    while data().join("slow").exists() && !over() {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !over() {
        whole(&record, &text);
    }
    let crash = data().join("crash");
    // SAFETY: as above. Home ends with the program above it.
    while !over() && unsafe { libc::getppid() } == above {
        if fs::remove_file(&crash).is_ok() {
            fs::remove_file(&record).unwrap();
            exit(3);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if data().exists() {
        say("home ended");
        let _ = fs::remove_file(&record);
    }
}

fn controller(program: &str) {
    listen();
    let name = if older() { program } else { COPIES[1] };
    if !older() {
        let status = serde_json::json!({"phase": "ready", "new_version": null,
            "controller_pid": std::process::id(), "controller_start": born()});
        whole(&data().join("update-controller/status.json"), &status);
    }
    let mut home = Command::new(program)
        .arg0(name)
        .args(["home", "--browser", "--no-open"])
        .env("FAKE_HOST", "1")
        .spawn()
        .unwrap();
    loop {
        if let Some(status) = home.try_wait().unwrap() {
            exit(status.code().unwrap_or(1));
        }
        if !data().exists() {
            home.wait().unwrap();
            return;
        }
        if ASKED.load(Ordering::SeqCst) {
            say("controller asked");
            // SAFETY: a signal to this program's own child.
            unsafe { libc::kill(home.id() as i32, libc::SIGTERM) };
            home.wait().unwrap();
            if !older() {
                fs::remove_file(data().join("update-controller/status.json")).unwrap();
            }
            say("controller ended");
            if data().join("again").exists() {
                start_again(program);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// As when another program starts Home again: it is there before this one ends.
fn start_again(program: &str) {
    let mut next = Command::new(program)
        .args(["home", "--browser", "--no-open"])
        .process_group(0)
        .spawn()
        .unwrap();
    let status = data().join("update-controller/status.json");
    while data().exists() && next.try_wait().unwrap().is_none() {
        let text = fs::read(&status).unwrap_or_default();
        let now: serde_json::Value = serde_json::from_slice(&text).unwrap_or_default();
        if now["controller_pid"] == next.id() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    let _ = fs::remove_file(to);
    fs::copy(from, to).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let words: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    // SAFETY: sets the mask of this program only.
    unsafe { libc::umask(0o077) };
    match words[..] {
        ["--version"] => println!("elastos 3.1.0"),
        ["home", "--browser", "--no-open", "--help"] => exit(if older() { 2 } else { 0 }),
        ["home", "--browser", ..] if std::env::var_os("FAKE_HOST").is_some() => host(),
        ["home", "--browser", ..] => {
            println!("Keep this terminal open. Press Ctrl+C to stop Home.");
            say(&words.join(" "));
            may_fail("home");
            let folder = data().join("update-controller");
            copy(Path::new(&args[0]), &folder.join("runtime"));
            let runtime = folder.join("runtime");
            let plain = runtime.to_string_lossy();
            let error = Command::new(&runtime)
                .arg0(if older() { &plain } else { COPIES[0] })
                .args(["__update-controller", "--receipt"])
                .arg(folder.join("receipt.json"))
                .env("FAKE_PROGRAM", &args[0])
                .exec();
            panic!("{error}");
        }
        ["__update-controller", "--receipt", _] => {
            controller(&std::env::var("FAKE_PROGRAM").unwrap())
        }
        // install-release --data-dir D --binary B --candidate R S H E [--check]
        ["install-release", "--data-dir", data, "--binary", binary, "--candidate", runtime, sources, _, _, ref check @ ..] =>
        {
            say(if check == ["--check"] {
                "install-release --check"
            } else {
                "install-release"
            });
            may_fail("install-release");
            // Home's writer puts right what was cut off before anything else.
            let _ = fs::remove_file(journal(binary));
            if check.is_empty() {
                copy(Path::new(runtime), Path::new(binary));
                copy(Path::new(sources), &Path::new(data).join("sources.json"));
            }
        }
        ["principal-root-upgrade", "--data-dir", _, "--backup-dir", _] => {
            say("principal-root-upgrade");
            may_fail("principal-root-upgrade");
        }
        ["setup"] => {
            say("setup");
            if journal(&args[0]).exists() {
                eprintln!("Error: an installation is not finished");
                exit(1);
            }
            println!("Installing Home.");
            println!("[1/2] home 12 KB ... ok (0.1 s)");
            fs::create_dir_all(data().join("capsules/home")).unwrap();
            fs::write(data().join("components.json"), "{}").unwrap();
            may_fail("setup");
            println!("[2/2] people 12 KB ... ok (0.1 s)");
        }
        _ => {
            eprintln!("Error: unknown command {words:?}");
            exit(2);
        }
    }
}
