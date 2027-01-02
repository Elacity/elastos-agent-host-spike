//! The browser front: the only process of a person's Home that talks to the
//! browser. `elastos home --browser` starts it beside Home.
//!
//! Home holds the keys, so it reads no byte that a browser sent. The front
//! accepts the browser's connections, reads the requests and passes on a clean
//! copy of each one over a private socket. It gets no key, no folder name and
//! no environment. Before it reads the first byte it shuts itself in
//! ([`confine`]): from then on it opens no file and starts no program. Home
//! does not start without that.
//!
//! Home answers this one child only, and every rule about who may do what
//! stays in Home. The front decides nothing; what passes through it is what
//! the browser sends, such as the cookie of a session.

use std::ffi::OsString;
use std::io;
use std::net::{SocketAddr, TcpListener as StdTcpListener, TcpStream as StdTcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{
    SocketAddr as UnixAddr, UnixListener as StdUnixListener, UnixStream as StdUnixStream,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context as _};
use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts as _, Request, State};
use axum::http::{header, request, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use axum::Router;
use axum_server::Handle;
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::{self, protocol::CloseFrame as HomesCloseFrame};

use super::browser_door::{BrowserDoor, SignedIn};

/// The hidden first argument of the front. It is no command: `main` looks for
/// it before it reads the command line or starts a thread.
pub const FRONT: &str = "__browser-front";
/// Who the browser is, in the front's word. A browser cannot send it: the
/// front removes what arrived under this name.
const PEER: HeaderName = HeaderName::from_static("x-elastos-browser-peer");
/// The front's own question: whose sign-in do these headers carry? Only a
/// message without [`PEER`] is one, so a browser cannot ask it.
const WHO: HeaderName = HeaderName::from_static("x-elastos-browser-who");
/// Home's answer decides only who goes first when there are too many.
const WHO_WAIT: Duration = Duration::from_secs(2);
/// A front starts in well under a second; a busy computer may take longer.
const READY: Duration = Duration::from_secs(30);
/// How long running answers may still take when Home stops, as before.
const DRAIN: Duration = Duration::from_secs(2);
/// A front that ends sooner than this did not work at all.
const SHORT_LIFE: Duration = Duration::from_secs(10);
const SHORT_LIVES: u32 = 3;
const SHUT_IN: u8 = b'r';
/// The private socket, by its name in the front's folder. On Linux this short
/// name is a part of the front's limits: see [`front_filter`].
const SOCKET: &str = "s";
const FINISH: u8 = b'f';

// -- Home's side ------------------------------------------------------------

/// A running front and the socket that only it may use.
struct Front {
    child: tokio::process::Child,
    pid: u32,
    /// The front ends when this closes, however Home ends.
    lifeline: UnixStream,
    answers: tokio::net::UnixListener,
    _folder: tempfile::TempDir,
    since: Instant,
}

impl Front {
    async fn start(program: &Path, doors: &[StdTcpListener]) -> anyhow::Result<Self> {
        let folder = private_folder()?;
        let socket = folder.path().join(SOCKET);
        let answers = StdUnixListener::bind(&socket)?;
        answers.set_nonblocking(true)?;
        let (ours, theirs) = StdUnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let mut lifeline = UnixStream::from_std(ours)?;

        // Home's own doors are marked so that no new program gets a copy of them.
        // The front gets these, which carry no mark and end with this start.
        let copies = doors.iter().map(StdTcpListener::try_clone);
        let copies = copies.collect::<io::Result<Vec<_>>>()?;
        let doors: Vec<RawFd> = copies.iter().map(AsRawFd::as_raw_fd).collect();
        let mut command = tokio::process::Command::new(program);
        command.env_clear().current_dir(folder.path());
        let mut arguments = vec![socket.into_os_string()];
        arguments.extend(doors.iter().map(|door| door.to_string().into()));
        #[cfg(not(test))]
        command.arg(FRONT).args(&arguments);
        #[cfg(test)]
        tests::ask_the_test_program(&mut command, &arguments);
        command
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .kill_on_drop(true);
        // SAFETY: fcntl is safe between fork and exec, and the closure owns
        // the numbers. Every other descriptor of Home closes on exec.
        unsafe {
            command.pre_exec(move || {
                for door in &doors {
                    if libc::fcntl(*door, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        // The child's end lives in the command; without this drop no end of
        // the child would ever show here.
        drop((command, copies));
        let pid = child.id().context("it ended at once")?;
        let word = tokio::time::timeout(READY, lifeline.read_u8())
            .await
            .context("it did not get ready in time")?
            .context("it ended before it was ready")?;
        ensure!(word == SHUT_IN, "it gave a wrong answer");
        Ok(Self {
            child,
            pid,
            lifeline,
            answers: tokio::net::UnixListener::from_std(answers)?,
            _folder: folder,
            since: Instant::now(),
        })
    }
}

/// A socket name holds about 100 bytes, and a long temporary folder leaves no
/// room for it.
fn private_folder() -> io::Result<tempfile::TempDir> {
    let usual = std::env::temp_dir().canonicalize().unwrap_or("/tmp".into());
    let base = if usual.as_os_str().len() > 80 {
        Path::new("/tmp")
    } else {
        &usual
    };
    tempfile::Builder::new()
        .prefix("ef-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(base.canonicalize()?)
}

/// The program that runs now, also when an update has replaced its file.
pub(crate) fn this_program() -> anyhow::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        return Ok("/proc/self/exe".into());
    }
    // This refuses a file that is no longer the one that runs.
    crate::running_executable::RunningExecutable::current()?;
    Ok(std::env::current_exe()?.canonicalize()?)
}

/// Home's look at the sign-in that a request carries. An error means that Home
/// could not look.
pub type LookForSignIn = dyn Fn(&HeaderMap) -> anyhow::Result<Option<SignedIn>> + Send + Sync;

/// Home's end: starts the front and answers it until Home stops.
pub struct FrontOffice {
    program: PathBuf,
    /// Home keeps the doors open for the next front and never accepts here.
    doors: Vec<StdTcpListener>,
    front: Front,
    stop: watch::Receiver<bool>,
    look: Arc<LookForSignIn>,
}

impl FrontOffice {
    /// Returns when the front has shut itself in. `stop` turns true when Home
    /// stops, together with a graceful shutdown of the handle that
    /// [`Self::serve`] gets.
    pub async fn open(
        program: PathBuf,
        listeners: Vec<tokio::net::TcpListener>,
        stop: watch::Receiver<bool>,
        look: Arc<LookForSignIn>,
    ) -> anyhow::Result<Self> {
        let doors = listeners
            .into_iter()
            .map(tokio::net::TcpListener::into_std)
            .collect::<io::Result<Vec<_>>>()?;
        let front = Front::start(&program, &doors)
            .await
            .context("Home could not start the part that talks to the browser")?;
        Ok(Self {
            program,
            doors,
            front,
            stop,
            look,
        })
    }

    /// A front that ends early gets a successor on the same doors. Only one
    /// that cannot live at all ends Home.
    pub async fn serve(self, app: Router, connections: Handle<UnixAddr>) -> io::Result<()> {
        let Self {
            program,
            doors,
            mut front,
            mut stop,
            look,
        } = self;
        let app = app.layer(axum::middleware::from_fn_with_state(look, name_the_browser));
        let mut short_lives = 0;
        loop {
            let Front {
                mut child,
                pid,
                mut lifeline,
                answers,
                _folder,
                since,
            } = front;
            let answering = axum_server::Server::<UnixAddr>::from_listener(answers)
                .handle(connections.clone())
                .acceptor(OnlyTheFront(pid))
                .serve(app.clone().into_make_service());
            tokio::pin!(answering);
            let ended = tokio::select! {
                // First, so that a front without work still hears the word.
                biased;
                () = async { drop(stop.wait_for(|stop| *stop).await) } => {
                    let _ = lifeline.write_u8(FINISH).await;
                    let finished = async {
                        if tokio::time::timeout(DRAIN + READY / 10, child.wait()).await.is_err() {
                            let _ = child.kill().await;
                        }
                    };
                    return tokio::join!(finished, &mut answering).1;
                }
                result = &mut answering => return result,
                ended = child.wait() => ended?,
            };
            short_lives = if since.elapsed() < SHORT_LIFE {
                short_lives + 1
            } else {
                0
            };
            if short_lives >= SHORT_LIVES {
                return Err(io::Error::other(format!(
                    "the part that talks to the browser keeps ending ({ended})"
                )));
            }
            eprintln!(
                "[gateway] the part that talks to the browser ended ({ended}); starting it again"
            );
            front = Front::start(&program, &doors)
                .await
                .map_err(io::Error::other)?;
        }
    }
}

/// Lets in the connections of one process and drops all others.
#[derive(Clone)]
struct OnlyTheFront(u32);

impl<S> axum_server::accept::Accept<UnixStream, S> for OnlyTheFront {
    type Stream = UnixStream;
    type Service = S;
    type Future = std::future::Ready<io::Result<(UnixStream, S)>>;

    fn accept(&self, stream: UnixStream, service: S) -> Self::Future {
        let caller = stream.peer_cred().map(|caller| caller.pid());
        std::future::ready(match caller {
            Ok(Some(pid)) if u32::try_from(pid) == Ok(self.0) => Ok((stream, service)),
            _ => Err(io::ErrorKind::PermissionDenied.into()),
        })
    }
}

/// Handlers ask who the browser is with `ConnectInfo`, as on a direct
/// connection.
async fn name_the_browser(
    State(look): State<Arc<LookForSignIn>>,
    mut request: Request,
    next: Next,
) -> Response {
    if !request.headers().contains_key(PEER) && request.headers().contains_key(WHO) {
        let headers = std::mem::take(request.headers_mut());
        let answer = tokio::task::spawn_blocking(move || look(&headers)).await;
        return match answer {
            Ok(Ok(None)) => [(WHO, "nobody".to_owned())].into_response(),
            Ok(Ok(Some(SignedIn { owner, name }))) => {
                let rank = if owner { "owner" } else { "person" };
                [(WHO, format!("{rank} {name}"))].into_response()
            }
            _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    let peer = request
        .headers_mut()
        .remove(PEER)
        .and_then(|peer| peer.to_str().ok()?.parse::<SocketAddr>().ok());
    let Some(peer) = peer else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    request.extensions_mut().insert(ConnectInfo(peer));
    next.run(request).await
}

// -- the front --------------------------------------------------------------

/// Runs the front when this process was started as one. `main` calls this
/// before it starts a thread, so [`confine`] holds for all of them.
pub fn run_if_front() -> anyhow::Result<bool> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().as_deref() != Some(FRONT.as_ref()) {
        return Ok(false);
    }
    be_the_front(arguments)?;
    Ok(true)
}

fn be_the_front(mut arguments: impl Iterator<Item = OsString>) -> anyhow::Result<()> {
    let socket = PathBuf::from(arguments.next().context("no socket")?);
    let mut doors = Vec::new();
    for door in arguments {
        let door: RawFd = door.to_str().context("no number")?.parse()?;
        ensure!(door > 2, "not a door");
        // SAFETY: Home opened these numbers for this process alone.
        doors.push(unsafe { StdTcpListener::from_raw_fd(door) });
    }
    let kept: Vec<RawFd> = doors.iter().map(AsRawFd::as_raw_fd).collect();
    close_all_but(&kept)?;
    // SAFETY: as above; Home gives the lifeline as standard input.
    let lifeline = unsafe { StdUnixStream::from_raw_fd(0) };
    lifeline.set_nonblocking(true)?;
    // Ctrl+C reaches every process of the terminal. Home says when to finish.
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    // This looks at a limit of the program, which the front cannot do later.
    let door = BrowserDoor::new();
    confine(&socket)?;
    // At the address of a door somebody listens, so only the limits refuse it.
    let refused = doors.iter().all(|door| {
        door.local_addr()
            .is_ok_and(|door| StdTcpStream::connect(door).is_err())
    });
    ensure!(
        refused && std::fs::File::open("/").is_err(),
        "the browser front could still open files or connections"
    );
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run_front(doors, lifeline, door))
}

/// Home may itself have been started with files that stay open in its children.
/// A process of Home keeps what Home gave it and the three standard descriptors.
pub(crate) fn close_all_but(kept: &[RawFd]) -> anyhow::Result<()> {
    let open: Vec<RawFd> = std::fs::read_dir("/dev/fd")?
        .map(|entry| Ok(entry?.file_name().to_str().context("no number")?.parse()?))
        .collect::<anyhow::Result<_>>()?;
    for number in open {
        if number > 2 && !kept.contains(&number) {
            // SAFETY: nothing in this process owns the number. The one that
            // listed the folder is closed by now, so its close only fails.
            unsafe { libc::close(number) };
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Desk {
    home: reqwest::Client,
    door: BrowserDoor,
}

impl Desk {
    async fn who(&self, headers: &HeaderMap) -> anyhow::Result<Option<SignedIn>> {
        let mut ask = self.home.get("http://home/").timeout(WHO_WAIT);
        for name in ["x-elastos-home-token", "cookie", "host"] {
            for value in headers.get_all(name) {
                ask = ask.header(name, value);
            }
        }
        let answer = ask.header(WHO, "?").send().await?.error_for_status()?;
        let word = answer.headers().get(WHO).context("no answer")?.to_str()?;
        Ok(word.split_once(' ').map(|(rank, name)| SignedIn {
            owner: rank == "owner",
            name: name.to_owned(),
        }))
    }
}

async fn run_front(
    doors: Vec<StdTcpListener>,
    lifeline: StdUnixStream,
    browsers: BrowserDoor,
) -> anyhow::Result<()> {
    let mut lifeline = UnixStream::from_std(lifeline)?;
    let desk = Desk {
        home: crate::tls_provider::reqwest_loopback_client_builder()
            .unix_socket(SOCKET)
            .http1_only()
            .build()?,
        door: browsers.clone(),
    };
    let connections = Handle::new();
    let service = Router::new()
        .fallback(pass_on)
        .with_state(desk)
        .into_make_service_with_connect_info::<SocketAddr>();
    let mut serving = Vec::new();
    for door in doors {
        let door = tokio::net::TcpListener::from_std(door)?;
        let server = axum_server::Server::<SocketAddr>::from_listener(door);
        let server = browsers.before(server).handle(connections.clone());
        serving.push(server.serve(service.clone()));
    }
    let serving = futures_util::future::try_join_all(serving);
    tokio::pin!(serving);
    lifeline.write_u8(SHUT_IN).await?;
    tokio::select! {
        result = &mut serving => { result?; }
        word = lifeline.read_u8() => {
            // Without the word Home is gone, and nobody can answer any more.
            if word.is_ok_and(|word| word == FINISH) {
                connections.graceful_shutdown(Some(DRAIN));
                serving.await?;
                while connections.connection_count() != 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }
    Ok(())
}

/// Headers that speak about one connection and not about the request.
fn drop_connection_headers(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse().ok())
        // A browser cannot take away what Home decides by.
        .filter(|name| {
            !matches!(
                *name,
                header::HOST | header::ORIGIN | header::CONTENT_LENGTH
            )
        })
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in [
        header::CONNECTION,
        header::PROXY_AUTHENTICATE,
        header::PROXY_AUTHORIZATION,
        header::TE,
        header::TRAILER,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
        header::EXPECT,
        HeaderName::from_static("keep-alive"),
        HeaderName::from_static("proxy-connection"),
    ] {
        headers.remove(name);
    }
}

fn refuse(status: StatusCode, why: &'static str) -> Response {
    (status, why).into_response()
}

async fn pass_on(
    State(desk): State<Desk>,
    ConnectInfo(browser): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let (mut parts, body) = request.into_parts();
    let Some(target) = parts
        .uri
        .path_and_query()
        .map(|target| target.as_str().to_owned())
        .filter(|target| target.starts_with('/'))
    else {
        return refuse(
            StatusCode::BAD_REQUEST,
            say!("server.this_is_not_a_page_of_home"),
        );
    };
    // Home tells its pages and its apps apart by this name.
    if parts.headers.get_all(header::HOST).iter().count() != 1 {
        return refuse(
            StatusCode::BAD_REQUEST,
            say!("server.the_request_names_no_home"),
        );
    }
    desk.door
        .request(browser, &parts.headers, || desk.who(&parts.headers))
        .await;
    let socket = WebSocketUpgrade::from_request_parts(&mut parts, &())
        .await
        .ok();
    let has_body = parts.headers.contains_key(header::TRANSFER_ENCODING)
        || parts
            .headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|length| length != "0");
    drop_connection_headers(&mut parts.headers);
    let Ok(peer) = HeaderValue::try_from(browser.to_string()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    parts.headers.insert(PEER, peer);
    if let Some(socket) = socket {
        return open_socket(socket, target, parts.headers).await;
    }

    let mut ask = desk
        .home
        .request(parts.method, format!("http://home{target}"))
        .headers(parts.headers);
    if has_body {
        ask = ask.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    match ask.send().await {
        Ok(answer) => {
            let (mut parts, body) = axum::http::Response::from(answer).into_parts();
            parts.extensions.clear();
            drop_connection_headers(&mut parts.headers);
            Response::from_parts(parts, Body::new(body))
        }
        Err(error) => no_answer(&error),
    }
}

fn no_answer(error: &(dyn std::error::Error + 'static)) -> Response {
    let mut cause = Some(error);
    while let Some(error) = cause {
        // A computer that runs for days may clean its temporary folder. The
        // next front gets a new socket.
        if error
            .downcast_ref::<io::Error>()
            .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            eprintln!("[browser-front] the way to Home is gone");
            std::process::exit(1);
        }
        cause = error.source();
    }
    refuse(
        StatusCode::BAD_GATEWAY,
        say!("server.home_did_not_answer_load_the_page_again"),
    )
}

// -- WebSockets: each side ends at the front, and only messages go on -------

async fn open_socket(browser: WebSocketUpgrade, target: String, headers: HeaderMap) -> Response {
    let ask = match homes_socket_request(target, headers) {
        Ok(ask) => ask,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let stream = match UnixStream::connect(SOCKET).await {
        Ok(stream) => stream,
        Err(error) => return no_answer(&error),
    };
    match tokio_tungstenite::client_async(ask, stream).await {
        Ok((home, _)) => browser.on_upgrade(move |browser| pass_messages(browser, home)),
        // Home's own refusal, such as 403, is the browser's answer.
        Err(tungstenite::Error::Http(answer)) => {
            let (mut parts, body) = answer.into_parts();
            drop_connection_headers(&mut parts.headers);
            parts.headers.remove(header::CONTENT_LENGTH);
            Response::from_parts(parts, Body::from(body.unwrap_or_default()))
        }
        Err(error) => no_answer(&error),
    }
}

fn homes_socket_request(
    target: String,
    mut headers: HeaderMap,
) -> anyhow::Result<request::Request<()>> {
    // No page of Home asks for a sub-protocol or an extension.
    for name in [
        header::SEC_WEBSOCKET_EXTENSIONS,
        header::SEC_WEBSOCKET_PROTOCOL,
    ] {
        headers.remove(name);
    }
    let key = tungstenite::handshake::client::generate_key();
    headers.insert(header::SEC_WEBSOCKET_KEY, key.try_into()?);
    headers.insert(
        header::SEC_WEBSOCKET_VERSION,
        HeaderValue::from_static("13"),
    );
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    let mut ask = request::Request::new(());
    *ask.uri_mut() = Uri::builder()
        .scheme("ws")
        .authority("home")
        .path_and_query(target)
        .build()?;
    *ask.headers_mut() = headers;
    Ok(ask)
}

type HomesSocket = tokio_tungstenite::WebSocketStream<UnixStream>;

async fn pass_messages(browser: WebSocket, home: HomesSocket) {
    let (mut to_browser, mut from_browser) = browser.split();
    let (mut to_home, mut from_home) = home.split();
    let up = async {
        while let Some(Ok(message)) = from_browser.next().await {
            let message = match message {
                Message::Text(text) => tungstenite::Message::Text(text),
                Message::Binary(bytes) => tungstenite::Message::Binary(bytes),
                Message::Close(why) => {
                    let why = why.map(|why| HomesCloseFrame {
                        code: why.code.into(),
                        reason: why.reason,
                    });
                    let _ = to_home.send(tungstenite::Message::Close(why)).await;
                    return;
                }
                // Each connection answers its own pings.
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            if to_home.send(message).await.is_err() {
                return;
            }
        }
    };
    let down = async {
        while let Some(Ok(message)) = from_home.next().await {
            let message = match message {
                tungstenite::Message::Text(text) => Message::Text(text),
                tungstenite::Message::Binary(bytes) => Message::Binary(bytes),
                tungstenite::Message::Close(why) => {
                    let why = why.map(|why| CloseFrame {
                        code: why.code.into(),
                        reason: why.reason,
                    });
                    let _ = to_browser.send(Message::Close(why)).await;
                    return;
                }
                _ => continue,
            };
            if to_browser.send(message).await.is_err() {
                return;
            }
        }
    };
    tokio::select! { () = up => {}, () = down => {} }
}

// -- shutting the front in --------------------------------------------------

/// Seatbelt: nothing but this socket. Doors that are open already stay open.
#[cfg(target_os = "macos")]
fn confine(socket: &Path) -> anyhow::Result<()> {
    unsafe extern "C" {
        fn sandbox_init(
            profile: *const libc::c_char,
            flags: u64,
            error: *mut *mut libc::c_char,
        ) -> libc::c_int;
    }
    let socket = socket
        .to_str()
        .filter(|path| !path.contains(['"', '\\', '\n', '\r']))
        .context("a socket name that a profile cannot hold")?;
    let profile = std::ffi::CString::new(format!(
        "(version 1)\n(deny default)\n(allow sysctl-read)\n\
         (allow network-inbound (local tcp \"localhost:*\"))\n\
         (allow network-outbound (remote unix-socket (literal \"{socket}\")))\n"
    ))?;
    let mut error = std::ptr::null_mut();
    // SAFETY: both pointers outlive the call. The process ends on an error, so
    // its text is not given back.
    let failed = unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) } != 0;
    ensure!(!failed, "macOS refused the browser front's limits");
    Ok(())
}

/// seccomp: the calls that passing on requests needs. Linux refuses all others,
/// also those that only a later Linux has.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn confine(_socket: &Path) -> anyhow::Result<()> {
    // SAFETY: getpid cannot fail.
    let mut program = front_filter(unsafe { libc::getpid() } as u32);
    let filter = libc::sock_fprog {
        len: program.len().try_into()?,
        filter: program.as_mut_ptr(),
    };
    // SAFETY: the filter outlives both calls, and this is the only thread.
    let installed = unsafe {
        let none: libc::c_ulong = 0;
        let filters = libc::c_ulong::from(libc::SECCOMP_MODE_FILTER);
        libc::prctl(
            libc::PR_SET_NO_NEW_PRIVS,
            1 as libc::c_ulong,
            none,
            none,
            none,
        ) == 0
            && libc::prctl(libc::PR_SET_SECCOMP, filters, &filter) == 0
    };
    ensure!(
        installed,
        "Linux refused the browser front's limits: {}",
        io::Error::last_os_error()
    );
    Ok(())
}

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
fn confine(_socket: &Path) -> anyhow::Result<()> {
    anyhow::bail!("this computer cannot shut the browser front in")
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn front_filter(own_pid: u32) -> Vec<libc::sock_filter> {
    const ALLOWED: &[libc::c_long] = &[
        // Connections that are open, and what the doors accept.
        libc::SYS_accept4,
        libc::SYS_close,
        libc::SYS_getpeername,
        libc::SYS_getsockname,
        libc::SYS_getsockopt,
        libc::SYS_read,
        libc::SYS_readv,
        libc::SYS_recvfrom,
        libc::SYS_setsockopt,
        libc::SYS_shutdown,
        libc::SYS_write,
        libc::SYS_writev,
        // Waiting, time and chance.
        libc::SYS_clock_getres,
        libc::SYS_clock_gettime,
        libc::SYS_clock_nanosleep,
        libc::SYS_epoll_create1,
        libc::SYS_epoll_ctl,
        libc::SYS_epoll_pwait,
        libc::SYS_eventfd2,
        libc::SYS_getrandom,
        libc::SYS_gettimeofday,
        libc::SYS_nanosleep,
        libc::SYS_ppoll,
        libc::SYS_restart_syscall,
        // Its own memory, threads and signals.
        libc::SYS_brk,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_futex,
        libc::SYS_getpid,
        libc::SYS_gettid,
        libc::SYS_madvise,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_mremap,
        libc::SYS_munmap,
        libc::SYS_rseq,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sched_getaffinity,
        libc::SYS_sched_yield,
        libc::SYS_set_robust_list,
        libc::SYS_sigaltstack,
    ];
    #[cfg(target_arch = "x86_64")]
    const OLDER_NAMES: &[libc::c_long] = &[libc::SYS_epoll_wait, libc::SYS_poll];
    #[cfg(target_arch = "aarch64")]
    const OLDER_NAMES: &[libc::c_long] = &[];
    /// `AUDIT_ARCH_*`: the machine, 64 bits, low byte first.
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = libc::EM_X86_64 as u32 | 0xC000_0000;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = libc::EM_AARCH64 as u32 | 0xC000_0000;
    // Where the kernel puts them in `seccomp_data`.
    const CALL: u32 = 0;
    const MACHINE: u32 = 4;
    const FIRST_ARGUMENT: u32 = 16;
    const EVERY_BIT: u32 = u32::MAX;
    const KIND_OF_SOCKET: u32 = 0xf;
    const STREAM: u32 = libc::SOCK_STREAM as u32;
    const AND_CONNECT: u32 = libc::MSG_FASTOPEN as u32;
    const THREAD: u32 = libc::CLONE_THREAD as u32;
    // A filter cannot read the address that `connect` gets, but it sees how
    // long it is. This is the family, one letter and the end of the name: the
    // socket in the front's own folder, which it cannot leave. An address of
    // another computer, or of another service on this one, is longer.
    const HOMES_SOCKET: u32 = (size_of::<libc::sa_family_t>() + SOCKET.len() + 1) as u32;

    let step = |code: u32, value: u32, yes: u8, no: u8| libc::sock_filter {
        code: code as u16,
        jt: yes,
        jf: no,
        k: value,
    };
    let load = |place| step(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, place, 0, 0);
    let is = |value, yes, no| step(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, value, yes, no);
    let answer = |what| step(libc::BPF_RET | libc::BPF_K, what, 0, 0);

    let mut program = vec![
        load(MACHINE),
        is(ARCH, 1, 0),
        answer(libc::SECCOMP_RET_KILL_PROCESS),
        load(CALL),
    ];
    for call in ALLOWED.iter().chain(OLDER_NAMES) {
        program.extend([is(*call as u32, 0, 1), answer(libc::SECCOMP_RET_ALLOW)]);
    }
    // An argument, the bits of it that count, and the value they must have.
    type Need = (u32, u32, u32);
    let limited: [(libc::c_long, &[Need]); 11] = [
        (libc::SYS_tgkill, &[(0, EVERY_BIT, own_pid)]),
        (libc::SYS_connect, &[(2, EVERY_BIT, HOMES_SOCKET)]),
        // A datagram socket could send to any name without `connect`.
        (
            libc::SYS_socket,
            &[
                (0, EVERY_BIT, libc::AF_UNIX as u32),
                (1, KIND_OF_SOCKET, STREAM),
            ],
        ),
        (libc::SYS_socketpair, &[(1, KIND_OF_SOCKET, STREAM)]),
        // This one can open a connection too.
        (libc::SYS_sendto, &[(3, AND_CONNECT, 0)]),
        // A thread is welcome, another process is not.
        (libc::SYS_clone, &[(0, THREAD, THREAD)]),
        (libc::SYS_prctl, &[(0, EVERY_BIT, libc::PR_SET_NAME as u32)]),
        (libc::SYS_fcntl, &[(1, EVERY_BIT, libc::F_GETFD as u32)]),
        (libc::SYS_fcntl, &[(1, EVERY_BIT, libc::F_SETFD as u32)]),
        (libc::SYS_fcntl, &[(1, EVERY_BIT, libc::F_GETFL as u32)]),
        (
            libc::SYS_fcntl,
            &[(1, EVERY_BIT, libc::F_DUPFD_CLOEXEC as u32)],
        ),
    ];
    for (call, needs) in limited {
        let mut rest = 3 * needs.len() as u8 + 1;
        program.extend([load(CALL), is(call as u32, 0, rest)]);
        for (argument, bits, value) in needs {
            rest -= 3;
            program.extend([
                load(FIRST_ARGUMENT + 8 * argument),
                step(libc::BPF_ALU | libc::BPF_AND | libc::BPF_K, *bits, 0, 0),
                is(*value, 0, rest),
            ]);
        }
        program.push(answer(libc::SECCOMP_RET_ALLOW));
    }
    // The C library asks for a thread with `clone3` first, whose flags a filter
    // cannot see, and then with `clone`.
    program.extend([
        load(CALL),
        is(libc::SYS_clone3 as u32, 0, 1),
        answer(libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32),
        answer(libc::SECCOMP_RET_ERRNO | libc::EPERM as u32),
    ]);
    program
}

/// The library's tests start Homes in the test program, which has no `main` of
/// `elastos`. It becomes the front in this module's own test instead.
#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    const ARGUMENTS: &str = "ELASTOS_TEST_BROWSER_FRONT";
    const TEST: &str = "api::browser_front::tests::the_test_program_as_front";

    pub(super) fn ask_the_test_program(
        command: &mut tokio::process::Command,
        arguments: &[OsString],
    ) {
        command
            .args(["--exact", TEST, "--nocapture"])
            .env(ARGUMENTS, arguments.join("\n".as_ref()));
    }

    #[test]
    fn the_test_program_as_front() {
        if let Ok(arguments) = std::env::var(ARGUMENTS) {
            super::be_the_front(arguments.split('\n').map(OsString::from)).unwrap();
        }
    }
}
