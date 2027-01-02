//! The stories of a household, told by the real programs: the start, the door,
//! the keepers and a small notebook in the place of each Home. The test does
//! what the pages do and reads what is on the disk.
#![cfg(unix)]

use serde_json::{json, Value};
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{mpsc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(120);

/// Held while a program starts and while ports are tried. A Mac opens a socket
/// first and says afterwards that no other program gets it, so a program that
/// starts in between keeps the port that is only being tried.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn begin(program: &mut Command) -> Child {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    program.spawn().unwrap()
}

/// 40 ports in a row that nobody uses, below those that the system gives out.
/// Each test asks for its own.
fn free_ports() -> u16 {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let own = 20_000 + (std::process::id() % 190) as u16 * 60;
    loop {
        let first = own + NEXT.fetch_add(60, Ordering::SeqCst) % 1_200;
        // The household listens at both addresses of this computer.
        let free = |port| {
            let own: [IpAddr; 2] = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
            own.iter()
                .all(|address| match TcpListener::bind((*address, port)) {
                    Ok(_) => true,
                    Err(e) => address.is_ipv6() && e.kind() == ErrorKind::AddrNotAvailable,
                })
        };
        if (first..first + 40).all(free) {
            return first;
        }
    }
}

fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let start = Instant::now();
    while !holds() {
        assert!(start.elapsed() < LIMIT, "this did not happen: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The lines that a program says, up to the one with `last` in it or its end.
/// A program that does neither in time is ended, and the test fails.
fn listen(program: &mut Child, last: &'static str, limit: Duration) -> Result<Vec<String>, String> {
    let said = BufReader::new(program.stdout.take().unwrap());
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = Vec::new();
        for line in said.lines() {
            lines.push(line.unwrap());
            if lines.last().unwrap().contains(last) {
                break;
            }
        }
        let _ = tell.send(lines);
    });
    told.recv_timeout(limit).map_err(|_| {
        let _ = program.kill();
        let _ = program.wait();
        format!("the program did not say {last:?} in {limit:?}")
    })
}

/// How a program ended. It has to end by itself.
fn ended(program: &mut Child) -> std::process::ExitStatus {
    let mut status = None;
    until("the program ends", || {
        status = program.try_wait().unwrap();
        status.is_some()
    });
    status.unwrap()
}

/// One request as a browser on this computer sends it.
fn send(port: u16, method: &str, path: &str, body: &str, own_page: bool) -> (u16, Vec<u8>) {
    let mark = if own_page {
        "x-elastos-household: 1\r\n"
    } else {
        ""
    };
    let (_, status, body) = exchange(port, method, path, body, mark);
    (status, body)
}

/// The head of the answer, its number and what follows.
fn exchange(
    port: u16,
    method: &str,
    path: &str,
    body: &str,
    marks: &str,
) -> (String, u16, Vec<u8>) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nhost: localhost:{port}\r\nconnection: close\r\ncontent-type: application/json\r\n{marks}content-length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(answer[..end].to_vec()).unwrap();
    let body = answer.split_off(end + 4);
    assert!(!head.to_lowercase().contains("transfer-encoding"), "{head}");
    let status = head[9..12].parse().unwrap();
    (head, status, body)
}

/// A request of our own page with this cookie. Answers with the cookie that
/// comes back, or with the sentence that the person reads.
fn with_cookie(port: u16, path: &str, body: &Value, cookie: &str) -> Result<String, String> {
    let marks = format!("x-elastos-household: 1\r\ncookie: other=1; {cookie}\r\n");
    let (head, status, body) = exchange(port, "POST", path, &body.to_string(), &marks);
    if status != 200 {
        return Err(String::from_utf8(body).unwrap());
    }
    let cookie = head
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "));
    Ok(cookie.unwrap_or_default().split(';').next().unwrap().into())
}

/// A request of our own page in a browser with this mark. Answers with what the
/// page gets and the mark that comes back, or with the sentence for the person.
fn with_mark(port: u16, path: &str, body: &Value, mark: &str) -> Result<(Value, String), String> {
    let marks = format!("x-elastos-household: {mark}\r\n");
    let (head, status, body) = exchange(port, "POST", path, &body.to_string(), &marks);
    let body = String::from_utf8(body).unwrap();
    let mark = head
        .lines()
        .find_map(|line| line.strip_prefix("x-elastos-household: "));
    if status != 200 {
        assert_eq!(mark, None, "a refusal gives the mark away");
        return Err(body);
    }
    let mark = mark.unwrap_or_default().to_owned();
    Ok((serde_json::from_str(&body).unwrap(), mark))
}

fn get(port: u16, path: &str) -> Value {
    let (status, body) = send(port, "GET", path, "", false);
    assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

/// Ok: the answer. Err: the sentence that the person reads.
fn post(port: u16, path: &str, body: &Value) -> Result<Value, String> {
    let (status, body) = send(port, "POST", path, &body.to_string(), true);
    let text = String::from_utf8(body).unwrap();
    match status {
        200 => Ok(serde_json::from_str(&text).unwrap()),
        409 => Err(text),
        _ => panic!("{path}: {status} {text}"),
    }
}

struct House {
    start: Option<Child>,
    folder: PathBuf,
    port: u16,
    /// The setup code, when the start showed one.
    setup: Option<String>,
}

impl House {
    fn start(folder: &Path, port: u16) -> Self {
        let mut start = begin(
            Command::new(env!("CARGO_BIN_EXE_household-try"))
                .args(["--folder", folder.to_str().unwrap()])
                .args(["--port", &port.to_string(), "--places", "4"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped()),
        );
        let said = listen(&mut start, "Ctrl+C", LIMIT).unwrap();
        if !said.last().is_some_and(|line| line.contains("Ctrl+C")) {
            let how = ended(&mut start);
            panic!("the start at port {port} ended with {how}, it said {said:?}");
        }
        let code = |line: &&str| line.len() == 29 && line.matches('-').count() == 4;
        let setup = said.iter().map(|line| line.trim()).find(code);
        Self {
            start: Some(start),
            folder: folder.to_owned(),
            port,
            setup: setup.map(str::to_owned),
        }
    }

    fn door(&self) -> Value {
        get(self.port, "/api/state")
    }

    fn code(&self) -> &str {
        self.setup.as_deref().expect("a setup code")
    }

    fn setup(&self, what: &str, mut body: Value) -> Result<Value, String> {
        body["code"] = json!(self.code());
        post(self.port, &format!("/api/setup/{what}"), &body)
    }

    fn invite(&self, name: &str, stay: &str) -> Invitation {
        Invitation::new(
            self.setup("invite", json!({"name": name, "stay": stay}))
                .unwrap(),
        )
    }

    /// Tells the start to stop, as Ctrl+C does, and waits for its end.
    fn stop(&mut self) {
        let mut start = self.start.take().unwrap();
        let id = nix::unistd::Pid::from_raw(start.id() as i32);
        nix::sys::signal::kill(id, nix::sys::signal::Signal::SIGTERM).unwrap();
        assert!(ended(&mut start).success());
        self.nobody_answers();
    }

    fn nobody_answers(&self) {
        for port in self.port..self.port + 25 {
            until("every program of the household stops", || {
                TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err()
            });
        }
    }

    /// Every byte that the household has on the disk.
    fn holds(&self, words: &str) -> Option<PathBuf> {
        fn look(path: &Path, words: &[u8]) -> Option<PathBuf> {
            let kind = std::fs::symlink_metadata(path).unwrap().file_type();
            if kind.is_dir() {
                let inside = std::fs::read_dir(path).unwrap();
                return inside
                    .map(|e| e.unwrap().path())
                    .find_map(|path| look(&path, words));
            }
            let found = kind.is_file()
                && std::fs::read(path)
                    .unwrap()
                    .windows(words.len())
                    .any(|part| part == words);
            found.then(|| path.to_owned())
        }
        look(&self.folder, words.as_bytes())
    }
}

impl Drop for House {
    fn drop(&mut self) {
        if let Some(mut start) = self.start.take() {
            // Its parts stop when it is gone.
            let _ = start.kill();
            let _ = start.wait();
        }
    }
}

struct Invitation {
    port: u16,
    code: String,
}

impl Invitation {
    fn new(made: Value) -> Self {
        let address = made["address"].as_str().unwrap();
        let port = address.trim_end_matches('/').rsplit(':').next().unwrap();
        Self {
            port: port.parse().unwrap(),
            code: made["code"].as_str().unwrap().to_owned(),
        }
    }

    fn move_in(&self, name: &str) -> Person {
        let passphrase = format!("the passphrase of {name}");
        let body =
            json!({"code": self.code, "name": name, "passphrase": passphrase, "accepted": true});
        let (made, mark) = with_mark(self.port, "/api/move-in", &body, "1").unwrap();
        let person = Person {
            port: self.port,
            mark,
            passphrase,
            paper: made["paper"].as_str().unwrap().to_owned(),
        };
        let written = json!({"text": person.paper[24..]});
        let first = with_cookie(self.port, "/api/paper/written", &written, "").unwrap();
        person.home_is_ready();
        with_cookie(person.home(), "/api/open", &person.typed(), &first).unwrap();
        person
    }
}

struct Person {
    port: u16,
    passphrase: String,
    paper: String,
    /// What the browser in which they moved in shows at their place.
    mark: String,
}

impl Person {
    fn state(&self) -> Value {
        get(self.port, "/api/state")
    }

    fn home(&self) -> u16 {
        self.port + 20
    }

    fn home_is_ready(&self) {
        until("a Home answers", || self.state()["home"]["ready"] == true);
    }

    fn typed(&self) -> Value {
        json!({"text": self.passphrase})
    }

    fn writes(&self, text: &str) {
        let written = json!({"passphrase": self.passphrase, "text": text});
        post(self.home(), "/api/save", &written).unwrap();
        assert_eq!(self.reads(), text);
    }

    fn reads(&self) -> String {
        let opened = post(self.home(), "/api/open", &self.typed()).unwrap();
        opened["text"].as_str().unwrap().to_owned()
    }

    fn asks(&self, want: Value) -> Result<Value, String> {
        post(
            self.port,
            "/api/decide",
            &json!({"passphrase": self.passphrase, "want": want}),
        )
    }
}

#[test]
fn a_family_lives_with_a_guest_and_nobody_is_above_the_others() {
    let base = tempfile::tempdir().unwrap();
    let mut house = House::start(&base.path().join("house"), free_ports());
    let setup = house.code().to_owned();
    let refused = house.setup("finish", json!({})).unwrap_err();
    assert!(refused.contains("move in first"), "{refused}");
    let invitations = [
        ("Anna", house.invite("Anna", "resident")),
        ("Ben", house.invite("Ben", "resident")),
        ("Carl", house.invite("Carl", "guest")),
    ];
    // Ben's invitation is worth nothing at Carl's place.
    let wrong = json!({"text": invitations[1].1.code});
    let refused = post(invitations[2].1.port, "/api/invitation", &wrong).unwrap_err();
    assert!(refused.contains("not for this place"), "{refused}");
    let [anna, ben, carl] = invitations.each_ref().map(|(name, one)| one.move_in(name));
    house.setup("finish", json!({})).unwrap();

    // The setup is over: its code does nothing any more.
    let refused = house
        .setup("invite", json!({"name": "Eve", "stay": "resident"}))
        .unwrap_err();
    assert!(refused.contains("no power any more"), "{refused}");
    // An invitation works once.
    let again = json!({"code": invitations[1].1.code, "name": "Eve", "passphrase": "the passphrase of Eve", "accepted": true});
    let refused = post(ben.port, "/api/move-in", &again).unwrap_err();
    assert!(refused.contains("lives here already"), "{refused}");

    // Each person has something that only they can read.
    ben.writes("Dear diary, Anna must not read this");
    anna.writes("A present for Ben");
    assert_eq!(ben.reads(), "Dear diary, Anna must not read this");
    // Anna set the computer up. At Ben's place she is nobody.
    for (path, body) in [
        ("/api/paper/new", anna.typed()),
        ("/api/pack", anna.typed()),
        ("/api/home/stop", anna.typed()),
        (
            "/api/leave",
            json!({"passphrase": anna.passphrase, "without_file": true}),
        ),
    ] {
        let refused = post(ben.port, path, &body).unwrap_err();
        assert!(
            refused.contains("does not open this place"),
            "{path}: {refused}"
        );
    }
    let refused = post(ben.port, "/api/forgot", &json!({"text": anna.paper})).unwrap_err();
    assert!(refused.contains("does not open this place"), "{refused}");
    let refused = post(ben.home(), "/api/open", &anna.typed()).unwrap_err();
    assert!(refused.contains("does not open this notebook"), "{refused}");

    // Somebody new comes later. Only the first person can ask for that.
    let dora = json!({"do": "invite", "name": "Dora", "stay": "resident"});
    for other in [&ben, &carl] {
        let refused = other.asks(dora.clone()).unwrap_err();
        assert!(refused.contains("Only the first person"), "{refused}");
    }
    let dora = Invitation::new(anna.asks(dora).unwrap()).move_in("Dora");
    let refused = anna
        .asks(json!({"do": "end_stay", "place": 2}))
        .unwrap_err();
    assert!(refused.contains("Only the stay of a guest"), "{refused}");
    anna.asks(json!({"do": "end_stay", "place": 3})).unwrap();
    assert!(carl.state()["ends_at"].is_u64() && carl.state()["ended"] == false);

    // Nothing on the disk tells what only a person may know.
    for secret in [
        "Dear diary",
        "A present for Ben",
        &setup,
        &setup.replace('-', ""),
        &anna.passphrase,
        &ben.passphrase,
        &ben.paper,
        &ben.paper.replace('-', ""),
    ] {
        assert_eq!(house.holds(secret), None, "{secret}");
    }
    assert!(
        house.holds("Ben").is_some(),
        "the search itself finds what is there"
    );

    // A new start finds everybody, asks for nothing and gives no new code.
    house.stop();
    let house = House::start(&house.folder, house.port);
    assert_eq!(house.setup, None);
    assert!(house.door()["setup_finished_at"].is_u64());
    for person in [&anna, &ben, &carl, &dora] {
        person.home_is_ready();
    }
    assert_eq!(ben.reads(), "Dear diary, Anna must not read this");
}

#[test]
fn a_forgotten_passphrase_comes_back_from_the_own_paper_only() {
    let base = tempfile::tempdir().unwrap();
    let house = House::start(&base.path().join("house"), free_ports());
    let mut ben = house.invite("Ben", "resident").move_in("Ben");
    ben.writes("what Ben keeps");
    for _ in 0..5 {
        let refused = post(
            ben.port,
            "/api/paper/new",
            &json!({"text": "is it this one?"}),
        );
        assert!(refused.unwrap_err().contains("does not open this place"));
    }
    let refused = post(ben.port, "/api/paper/new", &ben.typed()).unwrap_err();
    assert!(refused.contains("Too many wrong passphrases"), "{refused}");
    // The code of the setup and a code of nobody open nothing.
    for wrong in [house.code(), "ABCDE-FGHJK-LMNPQ-RSTUV-WXYZ2"] {
        let refused = post(ben.port, "/api/forgot", &json!({"text": wrong})).unwrap_err();
        assert!(refused.contains("does not open this place"), "{refused}");
    }
    let found = post(
        ben.port,
        "/api/forgot",
        &json!({"text": ben.paper.to_lowercase()}),
    )
    .unwrap();
    assert_eq!(found["passphrase"], ben.passphrase);
    ben.passphrase = found["passphrase"].as_str().unwrap().to_owned();
    assert_eq!(ben.reads(), "what Ben keeps");
}

#[test]
fn who_leaves_takes_everything_and_after_the_last_one_the_computer_is_as_new() {
    let base = tempfile::tempdir().unwrap();
    let mut house = House::start(&base.path().join("house"), free_ports());
    let anna = house.invite("Anna", "resident").move_in("Anna");
    let ben = house.invite("Ben", "guest").move_in("Ben");
    house.setup("finish", json!({})).unwrap();
    ben.writes("what Ben takes along");

    // A notebook has no System, so the page for leaving asks for no Recovery Kit.
    assert_eq!(ben.state()["home"]["recovery_kit"], false);
    let leave = json!({"passphrase": ben.passphrase});
    let refused = post(ben.port, "/api/leave", &leave).unwrap_err();
    assert!(refused.contains("Take your space along first"), "{refused}");
    post(ben.port, "/api/pack", &ben.typed()).unwrap();
    let packed = ben.state()["packed"].clone();
    // A page that saw no file cannot leave with this one.
    let refused = post(ben.port, "/api/leave", &leave).unwrap_err();
    assert!(refused.contains("Save the file first"), "{refused}");
    let (status, file) = send(
        ben.port,
        "GET",
        packed["address"].as_str().unwrap(),
        "",
        false,
    );
    assert_eq!(
        (status, file.len() as u64),
        (200, packed["size"].as_u64().unwrap())
    );
    let (status, _) = send(ben.port, "GET", "/api/away/ABCDE", "", false);
    assert_eq!(status, 404);
    // A Home that runs again writes on, so the file is not the whole any more.
    post(ben.port, "/api/home/start", &json!({})).unwrap();
    assert_eq!(ben.state()["packed"], Value::Null);
    let gone = json!({"passphrase": ben.passphrase, "saved_file": packed["address"]});
    let refused = post(ben.port, "/api/leave", &gone).unwrap_err();
    assert!(refused.contains("Take your space along first"), "{refused}");
    let both = json!({"passphrase": ben.passphrase, "without_file": true, "saved_file": packed["address"]});
    let refused = post(ben.port, "/api/leave", &both).unwrap_err();
    assert!(refused.contains("Take your space along first"), "{refused}");
    post(ben.port, "/api/pack", &ben.typed()).unwrap();
    let again = ben.state()["packed"]["address"].clone();
    // Nor can a page that chose to leave without a file, or saw an older one.
    for stale in [
        json!({"passphrase": ben.passphrase, "without_file": true}),
        json!({"passphrase": ben.passphrase, "saved_file": packed["address"]}),
        json!({"passphrase": ben.passphrase, "without_file": true, "saved_file": again}),
    ] {
        let refused = post(ben.port, "/api/leave", &stale).unwrap_err();
        assert!(refused.contains("Save the file first"), "{refused}");
    }
    // The file has to have gone out whole before the place is emptied.
    let leave = json!({"passphrase": ben.passphrase, "saved_file": again});
    let refused = post(ben.port, "/api/leave", &leave).unwrap_err();
    assert!(refused.contains("has not been sent"), "{refused}");
    let (status, file) = send(ben.port, "GET", again.as_str().unwrap(), "", false);
    assert_eq!(status, 200);
    let kept = house.folder.join("places/2/away.elastos-space");
    std::fs::write(&kept, &file[1..]).unwrap();
    let refused = post(ben.port, "/api/leave", &leave).unwrap_err();
    assert!(refused.contains("Make the file again"), "{refused}");
    std::fs::write(&kept, &file).unwrap();
    post(ben.port, "/api/leave", &leave).unwrap();
    assert_eq!(ben.state()["step"], "empty");
    assert_eq!(
        std::fs::read_dir(house.folder.join("places/2"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(house.holds("Ben"), None);

    // On another computer the passphrase or the paper opens the file.
    let away = base.path().join("ben.elastos-space");
    std::fs::write(&away, &file).unwrap();
    for (name, secret, opens) in [
        ("a", &ben.passphrase, true),
        ("b", &ben.paper, true),
        ("c", &anna.passphrase, false),
    ] {
        let to = base.path().join(name);
        let mut open = begin(
            Command::new(env!("CARGO_BIN_EXE_household-try"))
                .arg("open")
                .args([&away, &to])
                .stdin(Stdio::piped())
                .stdout(Stdio::null()),
        );
        writeln!(open.stdin.take().unwrap(), "{secret}").unwrap();
        assert_eq!(ended(&mut open).success(), opens);
        assert_eq!(to.join("notes.json").is_file(), opens);
        assert!(!to.join("program").exists());
    }

    // The place is free for somebody else. Then the last one leaves.
    let invited = anna
        .asks(json!({"do": "invite", "name": "Dora", "stay": "guest"}))
        .unwrap();
    assert_eq!(Invitation::new(invited).port, ben.port);
    let old_setup = house.code().to_owned();
    let leave = json!({"passphrase": anna.passphrase, "without_file": true});
    post(anna.port, "/api/leave", &leave).unwrap();
    let door = house.door();
    assert_eq!(
        (&door["people"], &door["invited"]),
        (&json!([]), &json!([]))
    );
    // Only the next start makes a code, so this page offers no setup.
    assert_eq!(door["waits_for_a_start"], true);
    let refused = house.setup("check", json!({})).unwrap_err();
    assert!(refused.contains("start it again"), "{refused}");
    for name in ["Anna", "Ben", "Dora"] {
        assert_eq!(house.holds(name), None);
    }
    house.stop();
    let house = House::start(&house.folder, house.port);
    assert_ne!(house.code(), old_setup);
    assert_eq!(house.door()["waits_for_a_start"], false);
    house.invite("Greta", "resident").move_in("Greta");
}

#[test]
fn a_stop_in_the_middle_is_finished_at_the_next_start() {
    let base = tempfile::tempdir().unwrap();
    let mut house = House::start(&base.path().join("house"), free_ports());
    let invitation = house.invite("Ben", "resident");
    let body = json!({"code": invitation.code, "name": "Ben", "passphrase": "the passphrase of Ben", "accepted": false});
    // All places share one account here, and Ben has to say that he read that.
    let refused = post(invitation.port, "/api/move-in", &body).unwrap_err();
    assert!(refused.contains("say that you accept it"), "{refused}");
    let mut body = body;
    body["accepted"] = json!(true);
    let first = post(invitation.port, "/api/move-in", &body).unwrap();
    // The power goes before Ben wrote his code down. Nothing says goodbye.
    let mut start = house.start.take().unwrap();
    start.kill().unwrap();
    start.wait().unwrap();
    house.nobody_answers();

    let mut house = House::start(&house.folder, house.port);
    let ben = Person {
        port: invitation.port,
        passphrase: "the passphrase of Ben".into(),
        paper: first["paper"].as_str().unwrap().into(),
        mark: String::new(),
    };
    assert_eq!(ben.state()["step"], "paper");
    let refused = post(ben.port, "/api/home/start", &json!({})).unwrap_err();
    assert!(refused.contains("Write your code down"), "{refused}");
    let new = post(ben.port, "/api/paper/new", &ben.typed()).unwrap()["paper"].clone();
    let new = new.as_str().unwrap();
    let refused = post(ben.port, "/api/paper/written", &json!({"text": "?????"})).unwrap_err();
    assert!(refused.contains("not the last five letters"), "{refused}");
    post(ben.port, "/api/paper/written", &json!({"text": new[24..]})).unwrap();
    ben.home_is_ready();
    assert!(post(ben.port, "/api/forgot", &json!({"text": ben.paper})).is_err());
    post(ben.port, "/api/forgot", &json!({"text": new})).unwrap();

    // The door knows Ben, and his card says that he was still moving in.
    let card = house.folder.join("places/1/card.json");
    let change = |step: &str| {
        let mut found: Value = serde_json::from_slice(&std::fs::read(&card).unwrap()).unwrap();
        found["step"] = json!(step);
        std::fs::write(&card, found.to_string()).unwrap();
    };
    house.stop();
    change("moving_in");
    let mut house = House::start(&house.folder, house.port);
    assert_eq!(
        ben.state()["step"],
        "paper",
        "he lives here, so nothing is taken back"
    );
    // A card of somebody whom the door never let in is cleared away.
    house.stop();
    change("moving_in");
    std::fs::remove_file(house.folder.join("record/household.json")).unwrap();
    let house = House::start(&house.folder, house.port);
    assert_eq!(ben.state()["step"], "empty");
    assert!(house.setup.is_some());
}

#[test]
fn a_new_home_waits_for_its_person() {
    let base = tempfile::tempdir().unwrap();
    let mut house = House::start(&base.path().join("house"), free_ports());
    let anna = house.invite("Anna", "resident").move_in("Anna");
    let invitation = house.invite("Ben", "resident");
    let body = json!({"code": invitation.code, "name": "Ben", "passphrase": "the passphrase of Ben", "accepted": true});
    let paper = post(invitation.port, "/api/move-in", &body).unwrap()["paper"].clone();
    let ben = Person {
        port: invitation.port,
        passphrase: "the passphrase of Ben".into(),
        paper: paper.as_str().unwrap().into(),
        mark: String::new(),
    };
    let first = json!({"text": ben.paper[24..]});
    let first = with_cookie(ben.port, "/api/paper/written", &first, "").unwrap();
    ben.home_is_ready();
    assert_eq!(ben.state()["home"]["new"], true);
    // Whoever comes before Ben is refused, whatever they know.
    let open = |cookie: &str| with_cookie(ben.home(), "/api/open", &ben.typed(), cookie);
    for cookie in ["", "household-try-first=", "household-try-first=ABCDE"] {
        let refused = open(cookie).unwrap_err();
        assert!(refused.contains("Nobody has opened"), "{refused}");
    }
    let refused = with_cookie(ben.port, "/api/home/first", &anna.typed(), "").unwrap_err();
    assert!(refused.contains("does not open this place"), "{refused}");
    // Ben comes back another day, with another browser. The key before ends.
    house.stop();
    let house = House::start(&house.folder, house.port);
    ben.home_is_ready();
    let second = with_cookie(ben.port, "/api/home/first", &ben.typed(), "").unwrap();
    assert!(open(&first).unwrap_err().contains("Nobody has opened"));
    open(&second).unwrap();
    // From now on it opens as always, and there is no first time any more.
    open("").unwrap();
    assert_eq!(ben.state()["home"]["new"], false);
    let none = with_cookie(ben.port, "/api/home/first", &ben.typed(), "").unwrap();
    assert_eq!(none, "");
    assert_eq!(anna.state()["home"]["new"], false);
    drop(house);
}

#[test]
fn a_page_from_elsewhere_cannot_use_a_place() {
    let base = tempfile::tempdir().unwrap();
    let house = House::start(&base.path().join("house"), free_ports());
    let body = json!({"code": house.code(), "name": "Eve", "stay": "resident"}).to_string();
    let (status, _) = send(house.port, "POST", "/api/setup/invite", &body, false);
    assert_eq!(status, 403);
    for page in ["/", "/door.js", "/shared.js", "/household.css"] {
        assert_eq!(send(house.port, "GET", page, "", false).0, 200, "{page}");
    }
    for page in ["/", "/place.js", "/shared.js", "/household.css"] {
        assert_eq!(
            send(house.port + 1, "GET", page, "", false).0,
            200,
            "{page}"
        );
    }
    assert_eq!(house.door()["invited"], json!([]));
    // A second start of the same household is refused.
    let elsewhere = free_ports().to_string();
    let mut second = begin(
        Command::new(env!("CARGO_BIN_EXE_household-try"))
            .args(["--folder", house.folder.to_str().unwrap()])
            .args(["--port", &elsewhere])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    );
    // One that starts says so. One that is refused says nothing and ends.
    let said = listen(&mut second, "", LIMIT).unwrap();
    if !said.is_empty() {
        second.kill().unwrap();
    }
    assert!(!ended(&mut second).success());
    assert_eq!(said, Vec::<String>::new());
    let said = second.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&said.stderr);
    assert!(said.contains("running already"), "{said}");
}

#[test]
fn a_program_that_never_gets_ready_ends_the_test() {
    // It ends by itself, so that this test also ends when the limit is gone.
    let mut stuck = begin(Command::new("sleep").arg("20").stdout(Stdio::piped()));
    let late = listen(&mut stuck, "Ctrl+C", Duration::from_millis(200)).unwrap_err();
    assert!(late.contains("did not say"), "{late}");
    assert!(stuck.try_wait().unwrap().is_some(), "it still runs");
}

#[test]
fn an_open_notebook_is_open_only_for_who_typed_the_passphrase() {
    let base = tempfile::tempdir().unwrap();
    let house = House::start(&base.path().join("house"), free_ports());
    let ben = house.invite("Ben", "resident").move_in("Ben");
    ben.writes("what Ben keeps");
    // Ben opens it and goes away. Another program of this computer comes by.
    let opened = post(ben.home(), "/api/open", &ben.typed()).unwrap();
    for page in ["/api/state", "/api/open", "/api/save", "/"] {
        let (_, found) = send(ben.home(), "GET", page, "", true);
        let found = String::from_utf8(found).unwrap();
        assert!(!found.contains("what Ben keeps"), "{page}: {found}");
    }
    for body in [
        json!({"text": "of somebody else"}),
        json!({"text": "of somebody else", "passphrase": "is it this one?"}),
    ] {
        let (status, _) = send(ben.home(), "POST", "/api/save", &body.to_string(), true);
        assert!(
            (400..500).contains(&status),
            "saved without the passphrase: {status}"
        );
    }
    assert_eq!(opened["text"], "what Ben keeps");
    assert_eq!(ben.reads(), "what Ben keeps");
}

#[test]
fn wrong_passphrases_from_elsewhere_do_not_keep_a_person_waiting() {
    let base = tempfile::tempdir().unwrap();
    let mut house = House::start(&base.path().join("house"), free_ports());
    let ben = house.invite("Ben", "resident").move_in("Ben");
    let new_paper = |mark: &str, passphrase: &str| {
        let typed = json!({"text": passphrase});
        with_mark(ben.port, "/api/paper/new", &typed, mark)
    };
    let five_wrong = |mark: &str| {
        for _ in 0..5 {
            let refused = new_paper(mark, "is it this one?").unwrap_err();
            assert!(refused.contains("does not open this place"), "{refused}");
        }
    };
    five_wrong("1");
    // Whoever is not known has to wait, also with a mark that they made up.
    for mark in ["1", "", &"0".repeat(64)] {
        let refused = new_paper(mark, &ben.passphrase).unwrap_err();
        assert!(refused.contains("Too many wrong passphrases"), "{refused}");
        assert!(refused.contains("code from your paper"), "{refused}");
    }
    // In another browser Ben's paper makes him known. It is the same mark.
    let paper = json!({"text": ben.paper});
    let (_, mark) = with_mark(ben.port, "/api/forgot", &paper, "1").unwrap();
    assert_eq!(mark, ben.mark);
    assert_eq!(mark.len(), 64);
    new_paper(&ben.mark, &ben.passphrase).unwrap();
    // His own browser has the limit too.
    five_wrong(&ben.mark);
    let refused = new_paper(&ben.mark, &ben.passphrase).unwrap_err();
    assert!(refused.contains("Too many wrong passphrases"), "{refused}");
    // The next day it is still his browser, and he can leave whatever others do.
    house.stop();
    let house = House::start(&house.folder, house.port);
    ben.home_is_ready();
    five_wrong("1");
    let leave = json!({"passphrase": ben.passphrase, "without_file": true});
    with_mark(ben.port, "/api/leave", &leave, &ben.mark).unwrap();
    assert_eq!(ben.state()["step"], "empty");
    drop(house);
}
