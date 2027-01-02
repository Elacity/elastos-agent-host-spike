//! The browser front as the built program runs it: what it passes on, whom
//! Home answers, and how both end.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use elastos_common::test_process::TestCommand as _;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::os::fd::AsRawFd as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::Router;
use elastos_server::api::browser_door::SignedIn;
use elastos_server::api::browser_front::{FrontOffice, FRONT};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio_tungstenite::tungstenite;

struct Home {
    address: SocketAddr,
    stop: tokio::sync::watch::Sender<bool>,
    handle: axum_server::Handle<std::os::unix::net::SocketAddr>,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn repeat(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    request: Request,
) -> impl IntoResponse {
    let line = format!("{} {}", request.method(), request.uri());
    let body = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap();
    let headers: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
        .collect();
    (
        [("set-cookie", "one=1"), ("x-kept", "yes")],
        [("connection", "x-kept-not"), ("x-kept-not", "no")],
        format!(
            "{line}\npeer {peer}\nbody {}\n{}\n",
            body.len(),
            headers.join("\n")
        ),
    )
}

async fn socket(socket: WebSocketUpgrade) -> Response {
    socket.on_upgrade(|mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            if message == Message::Text("end".into()) {
                let why = CloseFrame {
                    code: 4001,
                    reason: "asked".into(),
                };
                let _ = socket.send(Message::Close(Some(why))).await;
                return;
            }
            if socket.send(message).await.is_err() {
                return;
            }
        }
    })
}

/// The first part arrives, and the second one never does.
async fn endless() -> Body {
    let first = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"first"))]);
    Body::from_stream(first.chain(futures_util::stream::pending()))
}

/// The files this process has open, by the names the system gives them.
fn open_in(pid: u32) -> String {
    let listed = std::process::Command::new(if cfg!(target_os = "macos") {
        "lsof"
    } else {
        "ls"
    })
    .args(if cfg!(target_os = "macos") {
        vec!["-nP".to_owned(), "-p".to_owned(), pid.to_string()]
    } else {
        vec!["-l".to_owned(), format!("/proc/{pid}/fd")]
    })
    .test_output()
    .unwrap();
    String::from_utf8(listed.stdout).unwrap()
}

async fn start() -> Home {
    let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = door.local_addr().unwrap();
    let (stop, stopping) = tokio::sync::watch::channel(false);
    // Home's look at a sign-in: the cookie says who it is.
    let look = |headers: &HeaderMap| {
        let who = headers.get("cookie").and_then(|who| who.to_str().ok());
        Ok(who.map(|who| SignedIn {
            owner: who == "who=owner",
            name: who.to_owned(),
        }))
    };
    let program = env!("CARGO_BIN_EXE_elastos").into();
    let office = FrontOffice::open(program, vec![door], stopping, Arc::new(look))
        .await
        .unwrap();
    let app = Router::new()
        .route("/socket", get(socket))
        .route("/closed", get(|| async { (StatusCode::FORBIDDEN, "no") }))
        .route("/endless", get(endless))
        .fallback(any(repeat));
    let handle = axum_server::Handle::new();
    let serving = tokio::spawn(office.serve(app, handle.clone()));
    Home {
        address,
        stop,
        handle,
        serving,
    }
}

impl Home {
    async fn raw(&self, request: &str) -> String {
        let mut browser = TcpStream::connect(self.address).await.unwrap();
        browser.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        browser.read_to_end(&mut answer).await.unwrap();
        String::from_utf8(answer).unwrap()
    }

    async fn end(self) {
        self.handle.graceful_shutdown(Some(Duration::from_secs(2)));
        self.stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(20), self.serving)
            .await
            .expect("Home's end stops")
            .unwrap()
            .unwrap();
        // Nobody listens any more: the front has gone with its doors.
        assert!(TcpStream::connect(self.address).await.is_err());
    }
}

/// One page on a connection that stays open.
async fn page(browser: &mut TcpStream, more: &str) -> std::io::Result<()> {
    let request = format!("GET /page HTTP/1.1\r\nHost: home\r\n{more}\r\n");
    browser.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    // The page ends with the last header that Home saw and an empty line.
    while !(answer.windows(8).any(|part| part == b"\nbody 0\n") && answer.ends_with(b"\n")) {
        if browser.read_buf(&mut answer).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
    Ok(())
}

/// The fronts this test started: (process, private socket).
fn fronts() -> Vec<(u32, String)> {
    let listed = std::process::Command::new("ps")
        .args(["-axwwo", "pid=,ppid=,command="])
        .test_output()
        .unwrap();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let parent: u32 = words.next()?.parse().ok()?;
            let mut rest = words.skip_while(|word| *word != FRONT).skip(1);
            (parent == std::process::id()).then_some(())?;
            Some((pid, rest.next()?.to_owned()))
        })
        .collect()
}

/// One test, because a look at the running fronts needs them to be its own.
#[tokio::test(flavor = "multi_thread")]
async fn the_front_passes_on_what_a_browser_asks_and_nothing_else() {
    // Home's own starter may leave a file open for Home's children too.
    let folder = tempfile::tempdir().unwrap();
    let left_open = std::fs::File::create(folder.path().join("left-open-by-home")).unwrap();
    // SAFETY: this only lets children keep a descriptor that stays valid.
    assert_eq!(
        unsafe { libc::fcntl(left_open.as_raw_fd(), libc::F_SETFD, 0) },
        0
    );
    // A short name can stand for a folder whose own name leaves a socket no room.
    let long = folder.path().join("l".repeat(90));
    std::fs::create_dir(&long).unwrap();
    let short = folder.path().join("t");
    std::os::unix::fs::symlink(long, &short).unwrap();
    std::env::set_var("TMPDIR", short);
    let home = start().await;
    let host = home.address;

    // -- requests
    let answer = home
        .raw(&format!(
            "POST /a%20b/c?d=e%2Ff HTTP/1.1\r\nHost: {host}\r\nOrigin: null\r\n\
             X-Elastos-Browser-Peer: 192.0.2.1:9\r\nCookie: a=b\r\nX-Secret-Hop: 1\r\n\
             Connection: close, x-secret-hop, origin, host\r\nTransfer-Encoding: chunked\r\n\r\n\
             5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
        ))
        .await;
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    for part in [
        "\nPOST /a%20b/c?d=e%2Ff\n",
        "\nbody 11\n",
        "\ncookie: a=b\n",
        "\norigin: null\n",
        "\nset-cookie: one=1\r\n",
        "\nx-kept: yes\r\n",
        &format!("\nhost: {host}\n"),
        "\npeer 127.0.0.1:",
    ] {
        assert!(answer.contains(part), "{part:?} is missing: {answer}");
    }
    for part in [
        "192.0.2.1",
        "x-elastos-browser-peer",
        "x-secret-hop",
        "x-kept-not",
    ] {
        assert!(!answer.contains(part), "{part:?} came through: {answer}");
    }

    // -- a request that does not name one Home
    for hosts in ["", "Host: a\r\nHost: b\r\n"] {
        let answer = home
            .raw(&format!(
                "GET / HTTP/1.1\r\n{hosts}Connection: close\r\n\r\n"
            ))
            .await;
        assert!(answer.starts_with("HTTP/1.1 400 "), "{hosts:?}: {answer}");
    }

    // -- a large body in both directions, and a head without one
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .build()
        .unwrap();
    let url = format!("http://{host}/large");
    let large = client
        .put(&url)
        .body(vec![7_u8; 20 * 1024 * 1024])
        .send()
        .await
        .unwrap();
    assert!(large.text().await.unwrap().contains("\nbody 20971520\n"));
    let head = client.head(&url).send().await.unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    assert!(head.headers().contains_key("content-length"));

    // -- a stream arrives while it is made
    let mut endless = client
        .get(format!("http://{host}/endless"))
        .send()
        .await
        .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(20), endless.chunk()).await;
    assert_eq!(first.unwrap().unwrap().unwrap(), "first");

    // -- WebSockets
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{host}/socket"))
        .await
        .unwrap();
    for message in [
        tungstenite::Message::Text("typed".into()),
        tungstenite::Message::Binary(vec![0, 255]),
    ] {
        socket.send(message.clone()).await.unwrap();
        assert_eq!(socket.next().await.unwrap().unwrap(), message);
    }
    socket
        .send(tungstenite::Message::Text("end".into()))
        .await
        .unwrap();
    let Some(Ok(tungstenite::Message::Close(Some(why)))) = socket.next().await else {
        panic!("the reason of the close was lost");
    };
    assert_eq!((u16::from(why.code), &*why.reason), (4001, "asked"));
    match tokio_tungstenite::connect_async(format!("ws://{host}/closed")).await {
        Err(tungstenite::Error::Http(refused)) => {
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            assert_eq!(refused.into_body().unwrap(), b"no");
        }
        other => panic!("Home's refusal was lost: {other:?}"),
    }

    // -- Home answers its front and no other process
    let [(front, private)] = &fronts()[..] else {
        panic!("one Home has one front");
    };
    assert!(open_in(std::process::id()).contains("left-open-by-home"));
    assert!(!open_in(*front).contains("left-open-by-home"));
    let mut stranger = UnixStream::connect(private).await.unwrap();
    let _ = stranger
        .write_all(b"GET / HTTP/1.1\r\nHost: a\r\nx-elastos-browser-peer: 127.0.0.1:9\r\n\r\n")
        .await;
    let mut answer = Vec::new();
    let _ = stranger.read_to_end(&mut answer).await;
    assert!(answer.is_empty(), "Home answered another process");

    // -- a front that ends gets a successor on the same address
    // SAFETY: this test's own child.
    assert_eq!(unsafe { libc::kill(*front as i32, libc::SIGKILL) }, 0);
    let again = client.get(&url).timeout(Duration::from_secs(20)).send();
    assert_eq!(again.await.unwrap().status(), StatusCode::OK);
    let [(second, newer)] = &fronts()[..] else {
        panic!("the killed front has one successor");
    };
    assert_ne!((front, private), (second, newer));
    assert!(!Path::new(private).exists(), "the old socket is left");

    // -- a browser cannot ask the front's own question
    let answer = home
        .raw(&format!(
            "GET /who HTTP/1.1\r\nHost: {host}\r\nX-Elastos-Browser-Who: ?\r\n\
             Connection: close\r\n\r\n"
        ))
        .await;
    assert!(answer.contains("\nGET /who\n"), "{answer}");

    // -- strangers without end do not shut out somebody who is signed in
    let mut files = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit only writes the struct we own.
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) },
        0
    );
    let most = (files.rlim_cur / 4).min(2048) as usize;
    let mut signed_in = TcpStream::connect(host).await.unwrap();
    page(&mut signed_in, "Cookie: who=owner\r\n").await.unwrap();
    let mut strangers = vec![];
    for turn in 0..most {
        let mut stranger = TcpStream::connect(host).await.unwrap();
        if turn % 2 == 0 {
            page(&mut stranger, "").await.unwrap();
        }
        strangers.push(stranger);
    }
    let gone = |stranger: &TcpStream| stranger.try_read(&mut [0; 16]).is_ok_and(|read| read == 0);
    let left = || strangers.iter().filter(|stranger| !gone(stranger)).count();
    let soon = tokio::time::Instant::now() + Duration::from_secs(20);
    while left() > most / 2 {
        assert!(
            tokio::time::Instant::now() < soon,
            "strangers have no limit"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    page(&mut signed_in, "").await.unwrap();
    let mut late = TcpStream::connect(host).await.unwrap();
    page(&mut late, "Cookie: who=owner\r\n").await.unwrap();
    drop(strangers);

    // -- the end, while a stream still runs
    let mut endless = client
        .get(format!("http://{host}/endless"))
        .send()
        .await
        .unwrap();
    assert_eq!(endless.chunk().await.unwrap().unwrap(), "first");
    home.end().await;
    assert!(!Path::new(newer).exists(), "the socket is left");
    assert!(fronts().is_empty(), "the front outlived Home");
}
