//! The limit for all browsers together, at each door where Home takes their
//! connections. [`crate::connection_places`] says who has to go when it is
//! reached; this file tells it who is who.
//!
//! A connection comes in as new. With its first request it is a stranger's,
//! and with the first live sign-in that a request carries it is that person's.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap};
use axum_server::{accept::Accept, tls_rustls::RustlsAcceptor, Server};
use futures_util::task::AtomicWaker;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use crate::connection_places::{Holder, Place, Places, Rank, MOST_CONNECTIONS};

/// How long Home's word on a sign-in counts. After a no it asks again soon:
/// the person may have signed in.
const YES_COUNTS: Duration = Duration::from_secs(60);
const NO_COUNTS: Duration = Duration::from_secs(5);
const MOST_WORDS: usize = 4096;

/// Somebody with a live sign-in on this Home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    pub owner: bool,
    /// Tells people apart and says nothing about them.
    pub name: String,
}

/// Says that a connection has to end.
#[derive(Default)]
struct End {
    now: AtomicBool,
    connection: AtomicWaker,
}

/// Ends a connection when it is dropped. The connection does it itself, so
/// whoever drops this does not wait.
struct Cut(Arc<End>);

impl Drop for Cut {
    fn drop(&mut self) {
        self.0.now.store(true, Ordering::Release);
        self.0.connection.wake();
    }
}

type Words = HashMap<[u8; 32], (Option<SignedIn>, Instant)>;

/// One count for all sockets that Home listens on.
#[derive(Clone)]
pub(crate) struct BrowserDoor {
    places: Places<Cut>,
    open: Arc<Mutex<HashMap<SocketAddr, u64>>>,
    words: Arc<Mutex<Words>>,
}

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A quarter of the files this program may have open: the front needs two for
/// each connection, and Home has other files to open as well.
fn most_browsers() -> usize {
    #[cfg(unix)]
    {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit only writes the struct we own.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
            let files = usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX);
            return MOST_CONNECTIONS.min(files / 4);
        }
    }
    MOST_CONNECTIONS
}

/// HTTP/2, which browsers speak over TLS and a proxy may speak without it,
/// could carry many requests at once.
fn one_request_each<A>(mut server: Server<SocketAddr, A>) -> Server<SocketAddr, A> {
    server.http_builder().http2().max_concurrent_streams(1);
    server
}

impl BrowserDoor {
    pub(crate) fn new() -> Self {
        Self::with(Places::new("browser door", most_browsers()))
    }

    /// A door where nobody signs in: everybody has the same room.
    pub(crate) fn for_anybody() -> Self {
        Self::with(Places::with_rooms(
            "preview door",
            [most_browsers(), 0, 0, 0],
        ))
    }

    fn with(places: Places<Cut>) -> Self {
        Self {
            places,
            open: Arc::default(),
            words: Arc::default(),
        }
    }

    /// Lets a server take its connections through this door. Each carries one
    /// request at a time, so their number also limits the requests under way.
    pub(crate) fn before(&self, server: Server<SocketAddr>) -> Server<SocketAddr, Self> {
        one_request_each(server.acceptor(self.clone()))
    }

    /// The same for a server that speaks TLS: the connection has its place
    /// before its handshake.
    pub(crate) fn before_tls(
        &self,
        server: Server<SocketAddr, RustlsAcceptor>,
    ) -> Server<SocketAddr, RustlsAcceptor<Self>> {
        one_request_each(server.map(|tls| tls.acceptor(self.clone())))
    }

    /// A request has come from `browser`. `ask` is Home's look at its sign-in,
    /// and an error there means that nobody knows: then nothing changes.
    pub(crate) async fn request<F>(
        &self,
        browser: SocketAddr,
        headers: &HeaderMap,
        ask: impl FnOnce() -> F,
    ) where
        F: std::future::Future<Output = anyhow::Result<Option<SignedIn>>>,
    {
        let Some(id) = locked(&self.open).get(&browser).copied() else {
            return;
        };
        if self.places.rank(id) == Some(Rank::New) {
            self.places
                .seat(id, Rank::Stranger, Holder::at(browser.ip()));
        }
        let Some(key) = sign_in_key(headers) else {
            return;
        };
        let known = {
            let words = locked(&self.words);
            let word = words.get(&key);
            word.filter(|(_, until)| Instant::now() < *until)
                .map(|(person, _)| person.clone())
        };
        let person = match known {
            Some(person) => person,
            None => match ask().await {
                Ok(person) => {
                    self.remember(key, person.clone());
                    person
                }
                Err(_) => return,
            },
        };
        // A connection stays with the person it was used for last. Behind a
        // proxy others may use it too.
        if let Some(person) = person {
            let rank = if person.owner {
                Rank::Owner
            } else {
                Rank::Known
            };
            self.places.seat(id, rank, Holder::Named(person.name));
        }
    }

    fn remember(&self, key: [u8; 32], person: Option<SignedIn>) {
        let now = Instant::now();
        let counts = if person.is_some() {
            YES_COUNTS
        } else {
            NO_COUNTS
        };
        let mut words = locked(&self.words);
        if words.len() >= MOST_WORDS {
            words.retain(|_, (_, until)| now < *until);
        }
        // Many made-up sign-ins do not push out the real ones.
        if words.len() >= MOST_WORDS {
            words.retain(|_, (person, _)| person.is_some());
        }
        if words.len() < MOST_WORDS {
            words.insert(key, (person, now + counts));
        }
    }
}

/// What a request says about who sent it, or `None` when it says nothing.
fn sign_in_key(headers: &HeaderMap) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut any = false;
    // Which cookie counts depends on the name that the browser used for Home.
    for name in ["x-elastos-home-token", "cookie", header::HOST.as_str()] {
        for value in headers.get_all(name) {
            any |= name != header::HOST.as_str();
            hash.update(name);
            hash.update((value.len() as u64).to_be_bytes());
            hash.update(value.as_bytes());
        }
    }
    any.then(|| hash.finalize().into())
}

impl<S> Accept<TcpStream, S> for BrowserDoor {
    type Stream = Visit;
    type Service = S;
    type Future = std::future::Ready<io::Result<(Visit, S)>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        std::future::ready(Visit::new(self, stream).map(|visit| (visit, service)))
    }
}

/// One browser's connection, with its place.
pub(crate) struct Visit {
    place: Place<Cut>,
    end: Arc<End>,
    browser: SocketAddr,
    door: BrowserDoor,
    stream: TcpStream,
}

impl Visit {
    fn new(door: &BrowserDoor, stream: TcpStream) -> io::Result<Self> {
        let browser = stream.peer_addr()?;
        let end = Arc::<End>::default();
        let place = door
            .places
            .enter(Holder::at(browser.ip()), Cut(end.clone()))
            .ok_or(io::ErrorKind::ConnectionAborted)?;
        locked(&door.open).insert(browser, place.id());
        Ok(Self {
            place,
            end,
            browser,
            door: door.clone(),
            stream,
        })
    }

    /// Fails when this connection had to give up its place. Its task is woken
    /// for that, and then reads, writes or flushes.
    fn still_here(&self, cx: &Context<'_>) -> io::Result<()> {
        self.end.connection.register(cx.waker());
        if self.end.now.load(Ordering::Acquire) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        let mut open = locked(&self.door.open);
        // The same browser may have come again from there by now.
        if open.get(&self.browser) == Some(&self.place.id()) {
            open.remove(&self.browser);
        }
    }
}

impl AsyncRead for Visit {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.still_here(cx)?;
        let before = buf.filled().len();
        let read = Pin::new(&mut self.stream).poll_read(cx, buf);
        if buf.filled().len() > before {
            self.place.used();
        }
        read
    }
}

impl AsyncWrite for Visit {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.still_here(cx)?;
        let written = Pin::new(&mut self.stream).poll_write(cx, bytes);
        if matches!(written, Poll::Ready(Ok(_))) {
            self.place.used();
        }
        written
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        parts: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.still_here(cx)?;
        let written = Pin::new(&mut self.stream).poll_write_vectored(cx, parts);
        if matches!(written, Poll::Ready(Ok(_))) {
            self.place.used();
        }
        written
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.still_here(cx)?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// A small door with 2 new, 2 strangers, 3 known and 2 owner's places, and
    /// Home's look at the cookie `who`.
    async fn small_door(looks: Arc<Mutex<Vec<String>>>) -> SocketAddr {
        let door = BrowserDoor::with(Places::with_rooms("test", [2, 2, 3, 2]));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let known = door.clone();
        let greet = move |request: axum::extract::Request, next: axum::middleware::Next| {
            let (door, looks) = (known.clone(), looks.clone());
            async move {
                let &axum::extract::ConnectInfo(browser) = request.extensions().get().unwrap();
                let headers = request.headers().clone();
                let ask = || async {
                    let cookie = headers["cookie"].to_str()?.to_owned();
                    looks.lock().unwrap().push(cookie.clone());
                    anyhow::ensure!(cookie != "who=unreadable", "Home could not look");
                    Ok((cookie != "who=nobody").then(|| SignedIn {
                        owner: cookie == "who=owner",
                        name: cookie,
                    }))
                };
                door.request(browser, &headers, ask).await;
                next.run(request).await
            }
        };
        let app = axum::Router::new()
            .fallback(|| async { "home" })
            .layer(axum::middleware::from_fn(greet))
            .into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(door.before(Server::from_listener(listener)).serve(app));
        address
    }

    async fn ask(browser: &mut TcpStream, cookie: &str) -> io::Result<()> {
        let request = format!("GET / HTTP/1.1\r\nhost: home\r\n{cookie}\r\n");
        browser.write_all(request.as_bytes()).await?;
        let mut answer = Vec::new();
        while !answer.ends_with(b"home") {
            if browser.read_buf(&mut answer).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(())
    }

    /// Whether Home still holds the connection. What it closed ends at once.
    async fn open(browser: &mut TcpStream) -> bool {
        let end = browser.read_u8();
        tokio::time::timeout(Duration::from_millis(200), end)
            .await
            .is_err()
    }

    #[tokio::test]
    async fn strangers_push_out_strangers_and_nobody_who_is_signed_in() {
        let home = small_door(Arc::default()).await;
        let come = || async { TcpStream::connect(home).await.unwrap() };
        let (mut owner, mut guest) = (come().await, come().await);
        ask(&mut owner, "cookie: who=owner\r\n").await.unwrap();
        ask(&mut guest, "cookie: who=guest\r\n").await.unwrap();
        let mut strangers = vec![];
        for turn in 0..12 {
            let mut stranger = come().await;
            match turn % 3 {
                0 => ask(&mut stranger, "").await.unwrap(),
                1 => ask(&mut stranger, "cookie: who=nobody\r\n").await.unwrap(),
                // It says nothing, or never says the end of it.
                _ => stranger.write_all(b"GET / HTTP/1.1\r\n").await.unwrap(),
            }
            strangers.push(stranger);
        }
        let mut left = 0;
        for stranger in &mut strangers {
            left += usize::from(open(stranger).await);
        }
        assert_eq!(left, 4, "two new ones and two strangers");
        ask(&mut owner, "").await.unwrap();
        ask(&mut guest, "").await.unwrap();
        let mut late = come().await;
        ask(&mut late, "cookie: who=guest\r\n").await.unwrap();
    }

    /// Home asks once and goes by the answer. When it could not look, the
    /// connection keeps the place it had, and Home looks again next time.
    #[tokio::test]
    async fn a_look_that_failed_is_no_answer() {
        let looks: Arc<Mutex<Vec<String>>> = Arc::default();
        let home = small_door(looks.clone()).await;
        let mut guest = TcpStream::connect(home).await.unwrap();
        for _ in 0..3 {
            ask(&mut guest, "cookie: who=guest\r\n").await.unwrap();
        }
        assert_eq!(looks.lock().unwrap().len(), 1);
        for _ in 0..2 {
            ask(&mut guest, "cookie: who=unreadable\r\n").await.unwrap();
        }
        assert_eq!(looks.lock().unwrap().len(), 3);
        let mut strangers = vec![];
        for _ in 0..6 {
            let mut stranger = TcpStream::connect(home).await.unwrap();
            ask(&mut stranger, "").await.unwrap();
            strangers.push(stranger);
        }
        ask(&mut guest, "").await.unwrap();
    }

    /// Two requests at once on one connection would get round the limit. HTTP/2
    /// says in its first answer how many it takes.
    async fn carries_one_request_at_a_time(mut proxy: impl AsyncRead + AsyncWrite + Unpin) {
        proxy
            .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0")
            .await
            .unwrap();
        let mut head = [0; 9];
        proxy.read_exact(&mut head).await.unwrap();
        assert_eq!(head[3], 4, "no settings: {head:?}");
        let mut settings = vec![0; usize::from(head[2])];
        proxy.read_exact(&mut settings).await.unwrap();
        let most_streams = settings.chunks(6).find(|one| one[..2] == [0, 3]);
        assert_eq!(most_streams, Some(&[0, 3, 0, 0, 0, 1][..]));
    }

    #[tokio::test]
    async fn a_connection_carries_one_request_at_a_time() {
        let home = small_door(Arc::default()).await;
        carries_one_request_at_a_time(TcpStream::connect(home).await.unwrap()).await;
    }

    /// `elastos serve` speaks TLS, and there a browser takes HTTP/2 by itself.
    #[tokio::test]
    async fn a_connection_with_tls_carries_one_request_at_a_time_too() {
        use rustls::pki_types::{pem::PemObject as _, CertificateDer, ServerName};
        let folder = tempfile::tempdir().unwrap();
        let provider = crate::tls_provider::process_provider();
        let tls = elastos_tls::load_or_create_tls_config(folder.path(), provider.clone())
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = Server::from_listener(listener).acceptor(RustlsAcceptor::new(tls));
        let app = axum::Router::new().fallback(|| async { "home" });
        let door = BrowserDoor::for_anybody();
        tokio::spawn(door.before_tls(server).serve(app.into_make_service()));

        let mut roots = rustls::RootCertStore::empty();
        let own = CertificateDer::from_pem_file(folder.path().join("ca.pem")).unwrap();
        roots.add(own).unwrap();
        let mut browser = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        browser.alpn_protocols = vec![b"h2".to_vec()];
        let stream = tokio_rustls::TlsConnector::from(Arc::new(browser))
            .connect(
                ServerName::try_from("localhost").unwrap(),
                TcpStream::connect(address).await.unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
        assert_eq!(door.places.taken()[0], 1, "it came past the door");
        carries_one_request_at_a_time(stream).await;
    }
}
