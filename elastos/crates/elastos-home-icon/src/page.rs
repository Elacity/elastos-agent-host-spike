//! This program's own page. It is served to this computer only, under a secret
//! that only this person's own files and browser know. An address that is given
//! to another program works once, because other people of the same computer
//! can see the commands that run.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;

use crate::engine::{Ask, Board, Event};
use crate::place::{read_at_most, write_whole, Place};
use crate::words::Phase;

const HTML: &[u8] = include_bytes!("../page/index.html");
const CSS: &[u8] = include_bytes!("../page/page.css");
const JS: &[u8] = include_bytes!("../page/page.js");
const MARK: &[u8] = include_bytes!("../pictures/home.svg");
const FONT: &[u8] =
    include_bytes!("../../../../capsules/home/browser/assets/fonts/Inter-latin-var.woff2");
/// What a person types before everything of theirs is deleted.
const SURE: &str = "delete everything";
const HEAD: u64 = 16 << 10;
const BODY: usize = 4 << 10;
const AT_ONCE: usize = 32;
const WAIT: Duration = Duration::from_secs(20);

fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(crate::release::hex(&bytes))
}

pub struct Page {
    port: u16,
    token: String,
    tickets: Arc<Mutex<Vec<String>>>,
    door: PathBuf,
}

struct Shared {
    port: u16,
    token: String,
    tickets: Arc<Mutex<Vec<String>>>,
    board: Board,
    events: Sender<Event>,
    guests: AtomicUsize,
}

impl Page {
    pub fn serve(place: &Place, board: Board, events: Sender<Event>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let (token, tickets) = (secret()?, Arc::new(Mutex::new(Vec::new())));
        let shared = Arc::new(Shared {
            port,
            token: token.clone(),
            tickets: tickets.clone(),
            board,
            events,
            guests: AtomicUsize::new(0),
        });
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = shared.clone();
                if shared.guests.fetch_add(1, Ordering::SeqCst) >= AT_ONCE {
                    shared.guests.fetch_sub(1, Ordering::SeqCst);
                    continue;
                }
                std::thread::spawn(move || {
                    let _ = shared.answer(stream);
                    shared.guests.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        // A second start of this program finds this one here.
        let door = place.own.join("door.json");
        let text = serde_json::json!({"port": port, "token": token}).to_string();
        write_whole(&door, text.as_bytes(), 0o600)?;
        Ok(Self {
            port,
            token,
            tickets,
            door,
        })
    }

    /// An address of this page that works once.
    pub fn address(&self, name: &str) -> io::Result<String> {
        let ticket = secret()?;
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        let old = tickets.len().saturating_sub(7);
        tickets.drain(..old);
        tickets.push(ticket.clone());
        Ok(format!(
            "http://127.0.0.1:{}/open/{ticket}{name}",
            self.port
        ))
    }

    pub fn close(&self) {
        // Only this program's own door; a later one may stand there already.
        if read_at_most(&self.door, 4096)
            .is_ok_and(|text| String::from_utf8_lossy(&text).contains(&self.token))
        {
            let _ = std::fs::remove_file(&self.door);
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case")]
enum Pressed {
    Open,
    Page,
    Start,
    Stop,
    Log,
    Quit,
    AskRemove,
    StartWith { on: bool },
    Install { start_with: bool },
    Remove { everything: bool, typed: String },
}

impl Pressed {
    fn ask(self) -> Option<Ask> {
        Some(match self {
            Self::Open => Ask::Open,
            Self::Page => Ask::Page,
            Self::Start => Ask::Start,
            Self::Stop => Ask::Stop,
            Self::Log => Ask::ShowLog,
            Self::Quit => Ask::Quit,
            Self::AskRemove => Ask::AskRemove,
            Self::StartWith { on } => Ask::StartWithComputer(on),
            Self::Install { start_with } => Ask::Install { start_with },
            Self::Remove {
                everything: false, ..
            } => Ask::Remove { everything: false },
            Self::Remove {
                everything: true,
                typed,
            } if typed == SURE => Ask::Remove { everything: true },
            Self::Remove { .. } => return None,
        })
    }
}

struct Request {
    method: String,
    path: String,
    host: Option<String>,
    origin: Option<String>,
    json: bool,
    body: Vec<u8>,
}

fn read(stream: &TcpStream) -> io::Result<Request> {
    let bad = || io::Error::other("not a request");
    stream.set_read_timeout(Some(WAIT))?;
    stream.set_write_timeout(Some(WAIT))?;
    let mut from = BufReader::new(stream.take(HEAD + BODY as u64));
    let mut line = String::new();
    from.read_line(&mut line)?;
    let mut words = line.split_ascii_whitespace();
    let method = words.next().ok_or_else(bad)?.to_owned();
    let path = words.next().ok_or_else(bad)?.to_owned();
    let mut request = Request {
        method,
        path,
        host: None,
        origin: None,
        json: false,
        body: vec![],
    };
    let mut length = 0;
    loop {
        let mut line = String::new();
        if from.read_line(&mut line)? == 0 {
            return Err(bad());
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(bad)?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            // Two of the same would let two programs read two requests.
            "host" if request.host.is_some() => return Err(bad()),
            "host" => request.host = Some(value.to_owned()),
            "origin" => request.origin = Some(value.to_owned()),
            "content-type" => request.json = value == "application/json",
            "content-length" => length = value.parse().map_err(|_| bad())?,
            "transfer-encoding" => return Err(bad()),
            _ => {}
        }
    }
    if length > BODY {
        return Err(bad());
    }
    request.body = vec![0; length];
    from.read_exact(&mut request.body)?;
    Ok(request)
}

impl Shared {
    fn answer(&self, mut stream: TcpStream) -> io::Result<()> {
        let request = read(&stream)?;
        let own = format!("127.0.0.1:{}", self.port);
        let same_place = request.host.as_deref() == Some(&own)
            && request
                .origin
                .as_ref()
                .is_none_or(|from| *from == format!("http://{own}"));
        let mut say = |status: &str, kind: &str, more: &str, body: &[u8]| {
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
                 Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: same-origin\r\n\
                 X-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\n\
                 Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
                 font-src 'self'; img-src 'self'; connect-src 'self'; form-action 'none'; \
                 base-uri 'none'; frame-ancestors 'none'\r\n{more}\r\n",
                body.len()
            )?;
            stream.write_all(body)
        };
        let nothing = "text/plain; charset=utf-8";
        if !same_place {
            return say("403 Forbidden", nothing, "", b"");
        }
        if let Some(ticket) = request.path.strip_prefix("/open/") {
            let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
            let known = tickets.iter().position(|known| known == ticket);
            // Used up by the first who brings it.
            let known = known.map(|at| tickets.remove(at)).is_some();
            drop(tickets);
            return if known && request.method == "GET" {
                let more = format!("Location: /{}/\r\n", self.token);
                say("303 See Other", nothing, &more, b"")
            } else {
                let text = "This page was opened already. Open ElastOS Home again from your apps.";
                say("410 Gone", nothing, "", text.as_bytes())
            };
        }
        let inside = request
            .path
            .strip_prefix('/')
            .and_then(|path| path.strip_prefix(self.token.as_str()))
            .and_then(|path| path.strip_prefix('/'));
        let Some(name) = inside else {
            return say("404 Not Found", nothing, "", b"");
        };
        match (request.method.as_str(), name) {
            ("GET", "") => say("200 OK", "text/html; charset=utf-8", "", HTML),
            ("GET", "page.css") => say("200 OK", "text/css; charset=utf-8", "", CSS),
            ("GET", "page.js") => say("200 OK", "text/javascript; charset=utf-8", "", JS),
            ("GET", "home.svg") => say("200 OK", "image/svg+xml", "", MARK),
            ("GET", "inter.woff2") => say("200 OK", "font/woff2", "", FONT),
            ("GET", name) if name.starts_with("now?after=") => {
                let seen = name["now?after=".len()..].parse().unwrap_or(0);
                let (view, count) = self.board.after(seen, WAIT / 2);
                let body = serde_json::json!({"count": count, "view": view}).to_string();
                say("200 OK", "application/json", "", body.as_bytes())?;
                if view.phase != Phase::Running {
                    self.board.told(count);
                }
                Ok(())
            }
            ("POST", "opened") if request.json => {
                let (view, count) = self.board.now();
                if view.phase != Phase::Running
                    || view.start_failed
                    || serde_json::from_slice::<u64>(&request.body).ok() != Some(count)
                {
                    return say("400 Bad Request", nothing, "", b"");
                }
                self.board.told(count);
                say("204 No Content", nothing, "", b"")
            }
            ("POST", "do") if request.json => {
                let ask = serde_json::from_slice::<Pressed>(&request.body)
                    .ok()
                    .and_then(Pressed::ask);
                match ask {
                    Some(ask) => {
                        let _ = self.events.send(Event::Ask(ask));
                        say("204 No Content", nothing, "", b"")
                    }
                    None => say("400 Bad Request", nothing, "", b""),
                }
            }
            _ => say("404 Not Found", nothing, "", b""),
        }
    }
}

/// Gives a press to the program that runs already.
pub fn tell(place: &Place, pressed: &serde_json::Value) -> Result<(), String> {
    let text = read_at_most(&place.own.join("door.json"), 4096).map_err(|e| e.to_string())?;
    let door: serde_json::Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
    let port = door["port"].as_u64().ok_or("no port")?;
    let token = door["token"].as_str().ok_or("no token")?;
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(10))
        .build();
    agent
        .post(&format!("http://127.0.0.1:{port}/{token}/do"))
        .set("Content-Type", "application/json")
        .send_string(&pressed.to_string())
        .map(drop)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};

    fn page() -> (tempfile::TempDir, Place, Page, Board, Receiver<Event>) {
        let root = tempfile::tempdir().unwrap();
        let place = Place::under(
            root.path().to_path_buf(),
            |_| None,
            root.path().join("icon"),
        );
        place.make_own().unwrap();
        let (events, taken) = channel();
        let board = Board::default();
        let page = Page::serve(&place, board.clone(), events).unwrap();
        (root, place, page, board, taken)
    }

    fn raw(page: &Page, text: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", page.port)).unwrap();
        stream.write_all(text.as_bytes()).unwrap();
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        String::from_utf8_lossy(&answer).into_owned()
    }

    fn get(page: &Page, path: &str) -> String {
        raw(
            page,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                page.port
            ),
        )
    }

    fn post(page: &Page, more: &str, body: &str) -> String {
        let (port, token, length) = (page.port, &page.token, body.len());
        let head = format!("POST /{token}/do HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n");
        raw(
            page,
            &format!("{head}Content-Length: {length}\r\n{more}\r\n{body}"),
        )
    }

    const JSON: &str = "Content-Type: application/json\r\n";

    #[test]
    fn an_address_opens_the_page_once() {
        let (_root, _place, page, ..) = page();
        let address = page.address("#remove").unwrap();
        let path = address
            .strip_prefix(&format!("http://127.0.0.1:{}", page.port))
            .unwrap();
        let path = path.strip_suffix("#remove").unwrap();
        assert!(
            !address.contains(&page.token),
            "the lasting secret is in a command"
        );
        let first = get(&page, path);
        assert!(
            first.contains(&format!("\r\nLocation: /{}/\r\n", page.token)),
            "{first}"
        );
        assert!(get(&page, path).starts_with("HTTP/1.1 410"));
        let shown = get(&page, &format!("/{}/", page.token));
        assert!(shown.starts_with("HTTP/1.1 200") && shown.contains("Install</button>"));
        assert!(shown.contains("frame-ancestors 'none'"));
        for name in ["page.css", "page.js", "home.svg", "inter.woff2"] {
            assert!(get(&page, &format!("/{}/{name}", page.token)).starts_with("HTTP/1.1 200"));
        }
    }

    #[test]
    fn nobody_without_the_secret_and_no_other_page_is_heard() {
        let (_root, _place, page, _, taken) = page();
        let stop = r#"{"do":"stop"}"#;
        assert!(get(&page, "/").starts_with("HTTP/1.1 404"));
        assert!(get(&page, "/0000/").starts_with("HTTP/1.1 404"));
        assert!(get(&page, "/open/0000").starts_with("HTTP/1.1 410"));
        let from = |origin: &str| format!("{JSON}Origin: {origin}\r\n");
        assert!(post(&page, &from("https://a.example"), stop).starts_with("HTTP/1.1 403"));
        assert!(post(&page, &from("null"), stop).starts_with("HTTP/1.1 403"));
        assert!(post(&page, &from("http://localhost:8090"), stop).starts_with("HTTP/1.1 403"));
        assert!(post(&page, "Content-Type: text/plain\r\n", stop).starts_with("HTTP/1.1 404"));
        // Another name for this computer, as a foreign website can arrange.
        let token = &page.token;
        let named = format!(
            "GET /{token}/ HTTP/1.1\r\nHost: a.example:{}\r\n\r\n",
            page.port
        );
        assert!(raw(&page, &named).starts_with("HTTP/1.1 403"));
        assert!(taken.try_recv().is_err(), "a press was taken");
        let own = from(&format!("http://127.0.0.1:{}", page.port));
        assert!(post(&page, &own, stop).starts_with("HTTP/1.1 204"));
        assert!(matches!(taken.recv().unwrap(), Event::Ask(Ask::Stop)));
    }

    #[test]
    fn everything_is_deleted_only_with_the_typed_words() {
        let (_root, place, page, _, taken) = page();
        for body in [
            r#"{"do":"remove","everything":true,"typed":""}"#,
            r#"{"do":"remove","everything":true}"#,
            r#"{"do":"remove","everything":true,"typed":"delete"}"#,
            r#"{"do":"remove"}"#,
            r#"{"do":"other"}"#,
            "",
        ] {
            assert!(
                post(&page, JSON, body).starts_with("HTTP/1.1 400"),
                "{body}"
            );
        }
        assert!(taken.try_recv().is_err());
        let sure = serde_json::json!({"do": "remove", "everything": true, "typed": SURE});
        tell(&place, &sure).unwrap();
        assert!(matches!(
            taken.recv().unwrap(),
            Event::Ask(Ask::Remove { everything: true })
        ));
        let page_text = String::from_utf8_lossy(HTML).into_owned() + &String::from_utf8_lossy(JS);
        assert!(
            page_text.contains(&format!("Type <b>{SURE}</b>"))
                && page_text.contains(&format!("\"{SURE}\""))
        );
    }

    #[test]
    fn reading_running_does_not_acknowledge_the_installing_tab() {
        let (_root, _place, page, board, _) = page();
        let mut view = crate::engine::View::new();
        view.phase = crate::words::Phase::Running;
        board.show(view);
        let read = || get(&page, &format!("/{}/now?after=0", page.token));
        assert!(read().contains("\"phase\":\"running\""));
        assert!(!board.everything_told());
        let opened = |count| {
            raw(
                &page,
                &format!(
                    "POST /{}/opened HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{JSON}Content-Length: 1\r\n\r\n{count}",
                    page.token, page.port
                ),
            )
        };
        assert!(opened(2).starts_with("HTTP/1.1 400"));
        assert!(read().contains("\"count\":1"));
        assert!(!board.everything_told());
        assert!(opened(1).starts_with("HTTP/1.1 204"));
        assert!(board.everything_told());
    }

    #[test]
    fn a_page_hears_of_a_change_at_once_and_the_board_knows_it_was_told() {
        let (_root, _place, page, board, _) = page();
        board.show(crate::engine::View::new());
        let first = get(&page, &format!("/{}/now?after=0", page.token));
        assert!(
            first.contains("\"count\":1") && first.contains("\"phase\":\"new\""),
            "{first}"
        );
        let later = board.clone();
        let change = std::thread::spawn(move || {
            let mut view = crate::engine::View::new();
            view.version = "3.1.0".into();
            later.show(view);
        });
        let second = get(&page, &format!("/{}/now?after=1", page.token));
        assert!(
            second.contains("\"count\":2") && second.contains("3.1.0"),
            "{second}"
        );
        change.join().unwrap();
    }

    #[test]
    fn a_broken_or_endless_request_gets_no_answer() {
        let (_root, _place, page, _, taken) = page();
        let token = &page.token;
        let head = format!(
            "POST /{token}/do HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{JSON}",
            page.port
        );
        for more in [
            "Content-Length: 5000\r\n\r\n",
            "Content-Length: x\r\n\r\n",
            "Transfer-Encoding: chunked\r\n\r\n",
            "Host: b\r\n\r\n",
            "no colon\r\n\r\n",
        ] {
            assert_eq!(raw(&page, &format!("{head}{more}")), "", "{more}");
        }
        assert_eq!(raw(&page, &"x".repeat(1 << 17)), "");
        assert!(taken.try_recv().is_err());
    }

    #[test]
    fn the_door_is_private_and_closes_with_this_program_only() {
        use std::os::unix::fs::MetadataExt;
        let (_root, place, page, ..) = page();
        let door = place.own.join("door.json");
        assert_eq!(std::fs::metadata(&door).unwrap().mode() & 0o777, 0o600);
        write_whole(&door, b"{\"port\":1,\"token\":\"later\"}", 0o600).unwrap();
        page.close();
        assert!(door.exists(), "the door of a later program was closed");
        let text = serde_json::json!({"port": page.port, "token": page.token}).to_string();
        write_whole(&door, text.as_bytes(), 0o600).unwrap();
        page.close();
        assert!(!door.exists());
    }

    #[test]
    fn the_page_speaks_plainly() {
        let html = String::from_utf8_lossy(HTML).into_owned();
        let mut shown = String::new();
        let mut inside = false;
        for letter in html.chars() {
            match letter {
                '<' => inside = true,
                '>' => inside = false,
                _ if !inside => shown.push(letter),
                _ => {}
            }
        }
        crate::words::tests::plain(&shown);
    }
}
