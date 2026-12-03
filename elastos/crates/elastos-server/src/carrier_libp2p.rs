//! Optional in-process Carrier backend. Installed Homes select Iroh.
use super::*;
use libp2p::{
    core::ConnectedPoint,
    futures::{AsyncRead as FuturesRead, AsyncWrite as FuturesWrite},
    swarm::{
        dial_opts::{DialOpts, PeerCondition},
        ConnectionId, SwarmEvent,
    },
    Multiaddr, PeerId, Swarm, SwarmBuilder, Transport,
};
use std::{
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex as StdMutex,
    },
    task::{Context as TaskContext, Poll},
};
use tokio::{
    sync::{mpsc, oneshot, OwnedSemaphorePermit},
    time::Instant,
};
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt};
#[path = "carrier_libp2p_identity.rs"]
mod identity;
pub use identity::{Libp2pPeerAddr, Libp2pPeerKey};
#[path = "carrier_libp2p_handler.rs"]
mod handler;
#[path = "carrier_libp2p_ping.rs"]
mod ping;
#[path = "carrier_libp2p_topic.rs"]
mod topic;
use handler::{Activity, CarrierBehaviour, HandlerEvent, Open, SlotMap};
#[cfg(test)]
#[path = "carrier_libp2p_observe_tests.rs"]
mod observe;
#[cfg(test)]
#[path = "carrier_libp2p_tests.rs"]
mod tests;

const ADDRESS_BOOK_CAP: usize = 128;
const HANDSHAKE_UPGRADE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
const IDLE_CONN_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
const CROSS_DIAL_RETIRE_GRACE: Duration = Duration::from_millis(200);
const CLOSE_BEFORE_REDIAL_WAIT: Duration = Duration::from_millis(500);

#[derive(libp2p::swarm::NetworkBehaviour)]
struct Behaviour {
    limits: libp2p::connection_limits::Behaviour,
    carrier: CarrierBehaviour,
    ping: ping::BoundedPing,
    rendezvous: libp2p::rendezvous::client::Behaviour,
    server: libp2p::swarm::behaviour::toggle::Toggle<libp2p::rendezvous::server::Behaviour>,
}

fn admission_limits() -> libp2p::connection_limits::Behaviour {
    libp2p::connection_limits::Behaviour::new(
        libp2p::connection_limits::ConnectionLimits::default()
            .with_max_pending_incoming(Some(8))
            .with_max_pending_outgoing(Some(8))
            .with_max_established_incoming(Some(16))
            .with_max_established_outgoing(Some(16))
            .with_max_established(Some(32))
            .with_max_established_per_peer(Some(2)),
    )
}

fn transport_error() -> anyhow::Error {
    anyhow::anyhow!("Carrier transport failed").context(CarrierTransportFailure)
}

#[derive(Clone)]
pub struct Libp2pEndpoint {
    key: Libp2pPeerKey,
    commands: mpsc::UnboundedSender<Command>,
    slots: SlotMap,
    book: Libp2pAddressBook,
    state: Arc<Mutex<topic::State>>,
    #[cfg(test)]
    observations: Arc<observe::Observations>,
}
#[derive(Default)]
struct AddressEntries {
    by_peer: BTreeMap<Libp2pPeerKey, Vec<Multiaddr>>,
    oldest_first: std::collections::VecDeque<Libp2pPeerKey>,
}
#[derive(Clone, Default)]
pub struct Libp2pAddressBook(Arc<StdMutex<AddressEntries>>);
impl PeerAddressBook<Libp2pPeerKey, Libp2pPeerAddr> for Libp2pAddressBook {
    fn forget_addrs(&self, key: Libp2pPeerKey) {
        let mut book = self.0.lock().expect("Carrier address book");
        book.by_peer.remove(&key);
        if let Some(index) = book.oldest_first.iter().position(|peer| *peer == key) {
            book.oldest_first.remove(index);
        }
    }
    fn remember_addrs(&self, key: Libp2pPeerKey, endpoints: &[Libp2pPeerAddr]) {
        let addrs: Vec<_> = endpoints
            .iter()
            .flat_map(|endpoint| endpoint.addrs.iter().cloned())
            .collect();
        if addrs.len() > 8
            || addrs
                .iter()
                .any(|addr| !identity::valid_addr(addr, key.peer_id))
        {
            return;
        }
        let mut book = self.0.lock().expect("Carrier address book");
        if let Some(index) = book.oldest_first.iter().position(|peer| *peer == key) {
            book.oldest_first.remove(index);
        }
        book.by_peer.insert(key, addrs);
        book.oldest_first.push_back(key);
        while book.oldest_first.len() > ADDRESS_BOOK_CAP {
            if let Some(oldest) = book.oldest_first.pop_front() {
                book.by_peer.remove(&oldest);
            }
        }
    }
}

pub struct Libp2pNode {
    pub endpoint: Libp2pEndpoint,
    pub address: Libp2pPeerAddr,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Libp2pNode {
    /// Stop the owner and join every stream supervisor before fixture disposal.
    pub async fn shutdown(mut self) {
        let _ = self.endpoint.commands.send(Command::Stop);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for Libp2pNode {
    fn drop(&mut self) {
        let _ = self.endpoint.commands.send(Command::Stop);
    }
}

pub struct Libp2pClient {
    key: Libp2pPeerKey,
    conn: ConnectionId,
    eligible: Arc<AtomicBool>,
    endpoint: Libp2pEndpoint,
}
impl Clone for Libp2pClient {
    fn clone(&self) -> Self {
        Self {
            key: self.key,
            conn: self.conn,
            eligible: self.eligible.clone(),
            endpoint: self.endpoint.clone(),
        }
    }
}

impl Libp2pClient {
    pub async fn fetch_file_to<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        path: &str,
        writer: &mut W,
        expected_size: u64,
        progress: &mut (impl FnMut(u64, u64) -> Result<()> + Send),
    ) -> Result<()> {
        let (mut send, mut recv) =
            <Libp2pCarrierProviderInvoker as CarrierPeerRoute>::open(self).await?;
        tokio::time::timeout(
            file_transfer::IDLE_TIMEOUT,
            write_json_line(&mut send, &serde_json::json!({"op":"file","path":path})),
        )
        .await??;
        <Libp2pCarrierProviderInvoker as CarrierPeerRoute>::finish(&mut send).await?;
        file_transfer::receive_body(
            &mut recv,
            writer,
            expected_size,
            file_transfer::IDLE_TIMEOUT,
            progress,
        )
        .await
    }
}

enum Command {
    Dial {
        addr: Libp2pPeerAddr,
        until: Instant,
        reply: oneshot::Sender<Result<Libp2pClient>>,
    },
    Open {
        until: Instant,
        client: Libp2pClient,
        topic: bool,
        hold: bool,
        permit: OwnedSemaphorePermit,
        reply: oneshot::Sender<Result<TrackedStream>>,
    },
    Hold {
        client: Libp2pClient,
        reply: oneshot::Sender<Result<Libp2pClientGuard>>,
    },
    Failed {
        key: Libp2pPeerKey,
        conn: ConnectionId,
        reply: oneshot::Sender<Result<()>>,
    },
    Register {
        ttl: u64,
        namespace: libp2p::rendezvous::Namespace,
        server: PeerId,
        reply: oneshot::Sender<Result<()>>,
    },
    Discover {
        key: Libp2pPeerKey,
        server: PeerId,
        namespace: libp2p::rendezvous::Namespace,
        until: Instant,
        reply: oneshot::Sender<Result<Vec<Multiaddr>>>,
    },
    #[cfg(test)]
    Cached {
        key: Libp2pPeerKey,
        reply: oneshot::Sender<Vec<Multiaddr>>,
    },
    Stop,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Primary,
    StandbyRetire,
    StandbyCandidate,
    Retired,
    Failed,
}
struct Connection {
    key: Libp2pPeerKey,
    dialer: PeerId,
    established: Instant,
    last_ping: Option<Instant>,
    role: Role,
    eligible: Arc<AtomicBool>,
    activity: Arc<Activity>,
    streams: HashSet<u64>,
    topic_streams: HashSet<u64>,
    productive: HashSet<u64>,
    ping_failures: u8,
    idle: Option<Instant>,
    retire_at: Option<Instant>,
    grace: Duration,
}
struct PendingDial {
    key: Libp2pPeerKey,
    addrs: Vec<Multiaddr>,
    until: Instant,
    replies: Vec<oneshot::Sender<Result<Libp2pClient>>>,
}
struct PendingOpen {
    topic: bool,
    until: Instant,
    reply: oneshot::Sender<Result<TrackedStream>>,
    guard: StreamLifecycleGuard,
}
struct DiscoveredPeer {
    addrs: Vec<Multiaddr>,
    expires: Instant,
}
struct Discovery {
    key: Libp2pPeerKey,
    server: PeerId,
    namespace: libp2p::rendezvous::Namespace,
    until: Instant,
    pages: usize,
    rows: usize,
    reply: oneshot::Sender<Result<Vec<Multiaddr>>>,
}
struct Owner {
    swarm: Swarm<Behaviour>,
    endpoint: Libp2pEndpoint,
    connections: HashMap<ConnectionId, Connection>,
    dials: HashMap<ConnectionId, PendingDial>,
    opens: HashMap<u64, PendingOpen>,
    discovery: Option<Discovery>,
    discovered: BTreeMap<Libp2pPeerKey, DiscoveredPeer>,
    registrations: HashMap<(PeerId, libp2p::rendezvous::Namespace), oneshot::Sender<Result<()>>>,
    deferred: Vec<(
        Libp2pPeerAddr,
        Instant,
        Instant,
        oneshot::Sender<Result<Libp2pClient>>,
    )>,
    lifecycle: mpsc::UnboundedReceiver<Lifecycle>,
    lifecycle_tx: mpsc::UnboundedSender<Lifecycle>,
    next_stream: u64,
    data_dir: PathBuf,
    registry: Weak<ProviderRegistry>,
    signing_key: Option<ed25519_dalek::SigningKey>,
    browser_exit_network: Option<crate::collaboration_network::VerifiedCollaborationNetworkProfile>,
    tasks: tokio::task::JoinSet<()>,
    #[cfg(test)]
    task_connections: HashMap<tokio::task::Id, ConnectionId>,
    external: HashSet<Multiaddr>,
    closed_at: HashMap<PeerId, Instant>,
}

#[derive(Clone, Copy)]
enum Lifecycle {
    Productive(ConnectionId, u64),
    Unproductive(ConnectionId, u64),
    Closed(ConnectionId, u64),
    Invalid(ConnectionId),
}
struct ProductiveGuard {
    active: Arc<AtomicBool>,
    activity: Arc<Activity>,
    tx: mpsc::UnboundedSender<Lifecycle>,
    conn: ConnectionId,
    id: u64,
}
impl Drop for ProductiveGuard {
    fn drop(&mut self) {
        if self.active.swap(false, Ordering::AcqRel) {
            self.activity.count.fetch_sub(1, Ordering::AcqRel);
            self.activity.waker.wake();
            let _ = self.tx.send(Lifecycle::Unproductive(self.conn, self.id));
        }
    }
}
struct StreamLifecycleGuard {
    conn: ConnectionId,
    id: u64,
    activity: Arc<Activity>,
    productive: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<Lifecycle>,
    _permit: Option<OwnedSemaphorePermit>,
}
impl StreamLifecycleGuard {
    fn mark_productive(&self) {
        if !self.productive.swap(true, Ordering::AcqRel) {
            self.activity.count.fetch_add(1, Ordering::AcqRel);
            self.activity.waker.wake();
            let _ = self.tx.send(Lifecycle::Productive(self.conn, self.id));
        }
    }
}
impl Drop for StreamLifecycleGuard {
    fn drop(&mut self) {
        drop(ProductiveGuard {
            active: self.productive.clone(),
            activity: self.activity.clone(),
            tx: self.tx.clone(),
            conn: self.conn,
            id: self.id,
        });
        self._permit.take();
        let _ = self.tx.send(Lifecycle::Closed(self.conn, self.id));
    }
}
pub(crate) struct Libp2pClientGuard {
    _hold: ProductiveGuard,
}
pub struct TrackedStream {
    inner: libp2p::Stream,
    parsed: Arc<AtomicBool>,
    initial_wait: Option<Pin<Box<tokio::time::Sleep>>>,
    guard: StreamLifecycleGuard,
}
impl FuturesRead for TrackedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut [u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.as_mut().get_mut();
        poll_admitted_read(
            &mut this.inner,
            &this.parsed,
            &mut this.initial_wait,
            cx,
            buf,
        )
    }
}
fn poll_admitted_read<R: FuturesRead + Unpin>(
    reader: &mut R,
    parsed: &AtomicBool,
    deadline: &mut Option<Pin<Box<tokio::time::Sleep>>>,
    cx: &mut TaskContext<'_>,
    buf: &mut [u8],
) -> Poll<std::io::Result<usize>> {
    if !parsed.load(Ordering::Acquire)
        && deadline
            .as_mut()
            .is_some_and(|timer| std::future::Future::poll(timer.as_mut(), cx).is_ready())
    {
        return Poll::Ready(Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "Carrier admitted stream line deadline",
        )));
    }
    Pin::new(reader).poll_read(cx, buf)
}

impl FuturesWrite for TrackedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}
type SendHalf = tokio::io::WriteHalf<Compat<TrackedStream>>;
type RecvHalf = tokio::io::ReadHalf<Compat<TrackedStream>>;

impl Libp2pEndpoint {
    #[cfg(test)]
    pub(crate) async fn did_message_inbox(&self) -> Arc<StdMutex<Vec<DidMessageRecord>>> {
        self.state.lock().await.did_messages.clone()
    }
    #[cfg(test)]
    pub(crate) fn peer_id_string(&self) -> String {
        self.key.peer_id.to_string()
    }
    pub fn did(&self) -> String {
        self.key.did()
    }
    pub async fn connect(&self, addr: Libp2pPeerAddr, seconds: u64) -> Result<Libp2pClient> {
        self.dial(addr, seconds).await
    }
    pub fn remember(&self, addr: Libp2pPeerAddr) {
        self.book.remember_addrs(addr.key, &[addr]);
    }
    async fn dial(&self, mut addr: Libp2pPeerAddr, seconds: u64) -> Result<Libp2pClient> {
        let until = Instant::now() + Duration::from_secs(seconds);
        if addr.addrs.is_empty() {
            addr.addrs = self
                .book
                .0
                .lock()
                .expect("Carrier address book")
                .by_peer
                .get(&addr.key)
                .cloned()
                .unwrap_or_default();
        }
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Dial { addr, until, reply })
            .map_err(|_| transport_error())?;
        tokio::time::timeout_at(until, result)
            .await
            .map_err(|_| transport_error())?
            .map_err(|_| transport_error())?
    }
    #[cfg(test)]
    async fn open_hold(&self, client: &Libp2pClient) -> Result<TrackedStream> {
        self.open_stream(client, false, true).await
    }
    async fn open(&self, client: &Libp2pClient, topic: bool) -> Result<TrackedStream> {
        self.open_stream(client, topic, false).await
    }
    async fn open_stream(
        &self,
        client: &Libp2pClient,
        topic: bool,
        hold: bool,
    ) -> Result<TrackedStream> {
        let semaphore = {
            let mut slots = self.slots.lock().expect("Carrier stream slots");
            handler::prune(&mut slots);
            slots
                .entry(client.key.peer_id)
                .or_default()
                .outbound
                .clone()
        };
        let until = Instant::now() + CARRIER_PEER_LINE_WAIT;
        let permit = match tokio::time::timeout_at(until, semaphore.acquire_owned()).await {
            Ok(Ok(permit)) => permit,
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => return Err(anyhow::Error::new(CarrierStreamBusy)),
        };
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Open {
                until,
                client: client.clone(),
                topic,
                hold,
                permit,
                reply,
            })
            .map_err(|_| transport_error())?;
        tokio::time::timeout_at(until, result)
            .await
            .map_err(|_| transport_error())?
            .map_err(|_| transport_error())?
    }
    pub async fn register(&self, namespace: &str, server: Libp2pPeerKey) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Register {
                ttl: 7200,
                namespace: libp2p::rendezvous::Namespace::new(namespace.to_string())?,
                server: server.peer_id,
                reply,
            })
            .map_err(|_| transport_error())?;
        tokio::time::timeout(CARRIER_PEER_LINE_WAIT, result).await???;
        Ok(())
    }
    pub async fn discover(
        &self,
        did: &str,
        namespace: &str,
        server: Libp2pPeerKey,
        seconds: u64,
    ) -> Result<Libp2pPeerAddr> {
        let key = Libp2pPeerKey::from_did(did)?;
        let until = Instant::now() + Duration::from_secs(seconds);
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Discover {
                key,
                server: server.peer_id,
                namespace: libp2p::rendezvous::Namespace::new(namespace.into())?,
                until,
                reply,
            })
            .map_err(|_| transport_error())?;
        let addrs = tokio::time::timeout_at(until, result).await???;
        // The owner cache is the only copy. The address book is for tickets.
        Ok(Libp2pPeerAddr { key, addrs })
    }
}

/// Construct an alternate backend explicitly; installed startup uses start_carrier_node.
pub async fn start_libp2p_carrier_node(
    seed: [u8; 32],
    data_dir: PathBuf,
    registry: Weak<ProviderRegistry>,
    rendezvous_server: bool,
) -> Result<Libp2pNode> {
    let mut seed_copy = seed;
    let keypair = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed_copy)?;
    let key = Libp2pPeerKey::from_peer_id(keypair.public().to_peer_id())?;
    let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
    anyhow::ensure!(
        key.did() == encode_did_key(&signing_key.verifying_key())?,
        "Carrier startup DID mismatch"
    );
    let slots = SlotMap::default();
    #[cfg(test)]
    let observations = Arc::new(observe::Observations::default());
    let behaviour = Behaviour {
        limits: admission_limits(),
        carrier: CarrierBehaviour::new(slots.clone()),
        ping: ping::BoundedPing::new(),
        rendezvous: libp2p::rendezvous::client::Behaviour::new(keypair.clone()),
        server: rendezvous_server
            .then(|| {
                libp2p::rendezvous::server::Behaviour::new(
                    libp2p::rendezvous::server::Config::default()
                        .with_max_registration_per_peer(1)
                        .with_max_registration_total(32)
                        .with_max_stored_cookies(32),
                )
            })
            .into(),
    };
    let mut swarm = SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_other_transport(
            |key| -> std::result::Result<_, Box<dyn std::error::Error + Send + Sync>> {
                let tcp = libp2p::tcp::tokio::Transport::new(
                    libp2p::tcp::Config::default().nodelay(true),
                );
                #[cfg(test)]
                let tcp = observe::ObservedTransport {
                    inner: tcp,
                    observations: observations.clone(),
                };
                Ok(tcp
                    .upgrade(libp2p::core::upgrade::Version::V1Lazy)
                    .authenticate(libp2p::noise::Config::new(key)?)
                    .multiplex(libp2p::yamux::Config::default())
                    .timeout(HANDSHAKE_UPGRADE_TIMEOUT))
            },
        )?
        .with_behaviour(|_| behaviour)?
        .with_swarm_config(|config| {
            config
                .with_idle_connection_timeout(IDLE_CONN_TIMEOUT)
                .with_max_negotiating_inbound_streams(16)
        })
        .build();
    swarm.listen_on("/ip4/127.0.0.1/tcp/0".parse()?)?;
    let (commands, rx) = mpsc::unbounded_channel();
    let (lifecycle_tx, lifecycle) = mpsc::unbounded_channel();
    let endpoint = Libp2pEndpoint {
        key,
        commands,
        slots,
        book: Libp2pAddressBook::default(),
        state: Arc::new(Mutex::new(topic::State::new(key.peer_id))),
        #[cfg(test)]
        observations,
    };
    let (ready, listening) = oneshot::channel();
    let owner = Owner {
        swarm,
        endpoint: endpoint.clone(),
        connections: HashMap::new(),
        dials: HashMap::new(),
        opens: HashMap::new(),
        discovery: None,
        discovered: BTreeMap::new(),
        registrations: HashMap::new(),
        deferred: Vec::new(),
        lifecycle,
        lifecycle_tx,
        next_stream: 0,
        data_dir,
        registry,
        signing_key: Some(signing_key),
        browser_exit_network: None,
        tasks: tokio::task::JoinSet::new(),
        #[cfg(test)]
        task_connections: HashMap::new(),
        external: HashSet::new(),
        closed_at: HashMap::new(),
    };
    let task = tokio::spawn(owner.run(rx, ready));
    let address = match tokio::time::timeout(CARRIER_PEER_LINE_WAIT, listening).await {
        Ok(Ok(Ok(address))) => address,
        result => {
            let _ = endpoint.commands.send(Command::Stop);
            let _ = task.await;
            return Err(match result {
                Ok(Ok(Err(error))) => error,
                _ => transport_error(),
            });
        }
    };
    Ok(Libp2pNode {
        endpoint,
        address,
        task: Some(task),
    })
}

fn publish_namespace(
    rendezvous: &mut libp2p::rendezvous::client::Behaviour,
    namespace: libp2p::rendezvous::Namespace,
    server: PeerId,
    ttl: Option<u64>,
) -> std::result::Result<(), libp2p::rendezvous::client::RegisterError> {
    let publish = libp2p::rendezvous::client::Behaviour::register;
    publish(rendezvous, namespace, server, ttl)
}

impl Owner {
    fn spawn_task(
        &mut self,
        conn: ConnectionId,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let task = self.tasks.spawn(future);
        #[cfg(test)]
        {
            self.task_connections.insert(task.id(), conn);
            self.endpoint
                .observations
                .push(observe::Event::HandlerStarted(conn, task.id()));
        }
        drop((conn, task));
    }
    fn finished_task(
        &mut self,
        result: Option<std::result::Result<(tokio::task::Id, ()), tokio::task::JoinError>>,
    ) {
        #[cfg(test)]
        {
            let id = match &result {
                Some(Ok((id, ()))) => Some(*id),
                Some(Err(error)) => Some(error.id()),
                None => None,
            };
            if let Some(id) = id {
                if let Some(conn) = self.task_connections.remove(&id) {
                    self.endpoint
                        .observations
                        .push(observe::Event::HandlerFinished(conn, id));
                }
            }
        }
        drop(result);
    }

    fn primary(&self, peer: PeerId) -> Option<ConnectionId> {
        self.connections.iter().find_map(|(id, c)| {
            (c.key.peer_id == peer && c.role == Role::Primary && c.eligible.load(Ordering::Acquire))
                .then_some(*id)
        })
    }
    fn client(&self, conn: ConnectionId) -> Libp2pClient {
        let c = &self.connections[&conn];
        Libp2pClient {
            key: c.key,
            conn,
            eligible: c.eligible.clone(),
            endpoint: self.endpoint.clone(),
        }
    }
    fn idle_wait(c: &Connection, local: PeerId) -> Duration {
        if c.dialer == local {
            IDLE_CONN_TIMEOUT
        } else {
            CARRIER_PEER_LINE_WAIT
        }
    }
    fn new_guard(
        &mut self,
        conn: ConnectionId,
        permit: OwnedSemaphorePermit,
        topic: bool,
    ) -> Option<StreamLifecycleGuard> {
        let c = self.connections.get_mut(&conn)?;
        self.next_stream += 1;
        c.streams.insert(self.next_stream);
        if topic {
            c.topic_streams.insert(self.next_stream);
        }
        Some(StreamLifecycleGuard {
            conn,
            id: self.next_stream,
            activity: c.activity.clone(),
            productive: Arc::new(AtomicBool::new(false)),
            tx: self.lifecycle_tx.clone(),
            _permit: Some(permit),
        })
    }
    fn lifecycle(&mut self, event: Lifecycle) {
        let local = self.endpoint.key.peer_id;
        match event {
            Lifecycle::Productive(conn, id) => {
                if let Some(c) = self.connections.get_mut(&conn) {
                    c.productive.insert(id);
                    c.idle = None;
                }
            }
            Lifecycle::Unproductive(conn, id) => {
                if let Some(c) = self.connections.get_mut(&conn) {
                    if c.productive.remove(&id) && c.productive.is_empty() {
                        c.idle = Some(Instant::now() + Self::idle_wait(c, local));
                    }
                }
            }
            Lifecycle::Closed(conn, id) => {
                let mut close_drained = false;
                if let Some(c) = self.connections.get_mut(&conn) {
                    c.streams.remove(&id);
                    c.topic_streams.remove(&id);
                    if c.role == Role::Retired && c.streams.is_empty() && c.retire_at.is_none() {
                        c.retire_at = Some(Instant::now() + c.grace);
                    }
                    close_drained =
                        c.role == Role::Retired && c.streams.is_empty() && c.grace.is_zero();
                }
                if close_drained {
                    self.close(conn);
                }
                handler::prune(&mut self.endpoint.slots.lock().expect("Carrier stream slots"));
            }
            Lifecycle::Invalid(conn) => {
                if self
                    .connections
                    .get(&conn)
                    .is_some_and(|c| c.productive.is_empty())
                {
                    self.close(conn);
                }
            }
        }
    }
    fn drain_lifecycle(&mut self) {
        while let Ok(event) = self.lifecycle.try_recv() {
            self.lifecycle(event);
        }
    }
    fn close(&mut self, conn: ConnectionId) {
        #[cfg(test)]
        self.endpoint
            .observations
            .push(observe::Event::CloseRequested(conn));
        if let Some(c) = self.connections.get_mut(&conn) {
            c.eligible.store(false, Ordering::Release);
            c.role = Role::Failed;
            self.closed_at
                .entry(c.key.peer_id)
                .or_insert_with(Instant::now);
        }
        self.opens.retain(|_, o| o.guard.conn != conn);
        self.swarm.close_connection(conn);
    }
    fn cancel_queued_opens(&mut self, conn: ConnectionId) {
        use libp2p::swarm::{NotifyHandler, ToSwarm};
        let mut cancelled = Vec::new();
        self.swarm.behaviour_mut().carrier.queue.retain(|event| {
            if let ToSwarm::NotifyHandler {
                handler: NotifyHandler::One(id),
                event,
                ..
            } = event
            {
                if *id == conn {
                    cancelled.push(event.id);
                    return false;
                }
            }
            true
        });
        for id in cancelled {
            self.opens.remove(&id);
        }
    }
    async fn fail(&mut self, conn: ConnectionId) {
        let peer = self.connections.get(&conn).map(|c| c.key.peer_id);
        self.close(conn);
        {
            let mut state = self.endpoint.state.lock().await;
            state.remove_connection(conn);
            state.refresh_peers().await;
        }
        if let Some(peer) = peer {
            if self.primary(peer).is_none() {
                let survivor = self
                    .connections
                    .iter()
                    .filter(|(_, c)| {
                        c.key.peer_id == peer && c.role != Role::Failed && c.role != Role::Retired
                    })
                    .max_by_key(|(_, c)| c.established)
                    .map(|(id, _)| *id);
                if let Some(id) = survivor {
                    self.promote(id).await;
                }
            }
        }
    }
    async fn promote(&mut self, id: ConnectionId) {
        let Some(peer) = self.connections.get(&id).map(|c| c.key.peer_id) else {
            return;
        };
        let new_dialer = self.connections[&id].dialer;
        let retiring: Vec<_> = self
            .connections
            .iter()
            .filter(|(other, c)| {
                **other != id
                    && c.key.peer_id == peer
                    && c.role != Role::Failed
                    && c.role != Role::Retired
            })
            .map(|(id, _)| *id)
            .collect();
        for conn in retiring {
            self.cancel_queued_opens(conn);
        }
        for (old_id, c) in &mut self.connections {
            if *old_id != id
                && c.key.peer_id == peer
                && c.role != Role::Failed
                && c.role != Role::Retired
            {
                c.eligible.store(false, Ordering::Release);
                c.role = Role::Retired;
                c.grace = if c.dialer == new_dialer {
                    Duration::ZERO
                } else {
                    CROSS_DIAL_RETIRE_GRACE
                };
                if c.streams.is_empty() {
                    c.retire_at = Some(Instant::now() + c.grace);
                }
            }
        }
        let drained: Vec<_> = self
            .connections
            .iter()
            .filter(|(_, c)| c.role == Role::Retired && c.streams.is_empty() && c.grace.is_zero())
            .map(|(id, _)| *id)
            .collect();
        for conn in drained {
            self.close(conn);
        }
        let c = self.connections.get_mut(&id).expect("Carrier promotion");
        c.role = Role::Primary;
        c.eligible.store(true, Ordering::Release);
        {
            let mut state = self.endpoint.state.lock().await;
            state.promote(peer, id);
            state.refresh_peers().await;
        }
        self.open_needed_topics(true).await;
    }
    fn cache_discovery(&mut self, key: Libp2pPeerKey, addrs: Vec<Multiaddr>, ttl: u64) {
        self.discovered
            .retain(|_, peer| peer.expires > Instant::now());
        if self.discovered.len() >= 32 && !self.discovered.contains_key(&key) {
            if let Some(oldest) = self
                .discovered
                .iter()
                .min_by_key(|(_, peer)| peer.expires)
                .map(|(key, _)| *key)
            {
                self.discovered.remove(&oldest);
            }
        }
        self.discovered.insert(
            key,
            DiscoveredPeer {
                addrs,
                expires: Instant::now() + Duration::from_secs(ttl),
            },
        );
    }
    fn resolve_addr(&mut self, mut addr: Libp2pPeerAddr) -> Result<Libp2pPeerAddr> {
        self.discovered
            .retain(|_, peer| peer.expires > Instant::now());
        if addr.addrs.is_empty() {
            if let Some(peer) = self.discovered.get(&addr.key) {
                addr.addrs = peer.addrs.clone();
            }
        }
        anyhow::ensure!(
            !addr.addrs.is_empty()
                && addr.addrs.len() <= 8
                && addr
                    .addrs
                    .iter()
                    .all(|a| identity::valid_addr(a, addr.key.peer_id)),
            "Carrier explicit address snapshot unavailable"
        );
        Ok(addr)
    }
    fn dial(
        &mut self,
        addr: Libp2pPeerAddr,
        until: Instant,
        reply: oneshot::Sender<Result<Libp2pClient>>,
    ) {
        if let Some(conn) = self.primary(addr.key.peer_id) {
            let _ = reply.send(Ok(self.client(conn)));
            return;
        }
        let addr = match self.resolve_addr(addr) {
            Ok(addr) => addr,
            Err(_) => {
                let _ = reply.send(Err(transport_error()));
                return;
            }
        };
        if let Some(pending) = self
            .dials
            .values_mut()
            .find(|pending| pending.key == addr.key && pending.addrs == addr.addrs)
        {
            pending.until = pending.until.max(until);
            pending.replies.push(reply);
            return;
        }
        // addresses() disables behaviour address extension in swarm 0.47.1.
        // This is the sole provider-authorized dial site.
        // Redial uses a new local port. Reusing the listen port hits
        // EADDRINUSE on macOS while the previous socket is still closing.
        let opts = DialOpts::peer_id(addr.key.peer_id)
            .addresses(addr.addrs.clone())
            .allocate_new_port()
            .condition(PeerCondition::Always)
            .build();
        let conn = opts.connection_id();
        self.swarm
            .behaviour_mut()
            .carrier
            .expected
            .insert(conn, addr.key);
        self.dials.insert(
            conn,
            PendingDial {
                key: addr.key,
                addrs: addr.addrs,
                until,
                replies: vec![reply],
            },
        );
        if self.swarm.dial(opts).is_err() {
            self.dial_failed(conn);
        }
    }
    fn dial_failed(&mut self, conn: ConnectionId) {
        self.swarm.behaviour_mut().carrier.expected.remove(&conn);
        if let Some(pending) = self.dials.remove(&conn) {
            for reply in pending.replies {
                let _ = reply.send(Err(transport_error()));
            }
        }
    }
    fn begin_authenticated_hold(&mut self, client: &Libp2pClient) -> Result<Libp2pClientGuard> {
        let authenticated = self.connections.get(&client.conn).is_some_and(|c| {
            c.key == client.key
                && c.role == Role::Primary
                && c.eligible.load(Ordering::Acquire)
                && Libp2pPeerKey::from_peer_id(c.key.peer_id).is_ok()
        });
        if !authenticated {
            return Err(anyhow::anyhow!(
                "Carrier hold requires the authenticated peer"
            ));
        }
        let connection = self
            .connections
            .get_mut(&client.conn)
            .expect("authenticated Carrier connection");
        self.next_stream += 1;
        let id = self.next_stream;
        connection.productive.insert(id);
        connection.idle = None;
        connection.activity.count.fetch_add(1, Ordering::AcqRel);
        connection.activity.waker.wake();
        Ok(Libp2pClientGuard {
            _hold: ProductiveGuard {
                active: Arc::new(AtomicBool::new(true)),
                activity: connection.activity.clone(),
                tx: self.lifecycle_tx.clone(),
                conn: client.conn,
                id,
            },
        })
    }
    async fn command(&mut self, command: Command) -> bool {
        self.drain_lifecycle();
        match command {
            #[cfg(test)]
            Command::Cached { key, reply } => {
                use libp2p::swarm::NetworkBehaviour;
                let addrs = self
                    .swarm
                    .behaviour_mut()
                    .rendezvous
                    .handle_pending_outbound_connection(
                        ConnectionId::new_unchecked(0),
                        Some(key.peer_id),
                        &[],
                        libp2p::core::Endpoint::Dialer,
                    )
                    .unwrap_or_default();
                let _ = reply.send(addrs);
            }
            Command::Stop => return false,
            Command::Dial { addr, until, reply } => {
                if self
                    .connections
                    .values()
                    .any(|c| c.key == addr.key && c.role == Role::Failed)
                    && self.primary(addr.key.peer_id).is_none()
                {
                    let close_at = *self
                        .closed_at
                        .entry(addr.key.peer_id)
                        .or_insert_with(Instant::now)
                        + CLOSE_BEFORE_REDIAL_WAIT;
                    self.deferred.push((addr, until, close_at, reply));
                    return true;
                }
                self.dial(addr, until, reply);
            }
            Command::Hold { client, reply } => {
                let _ = reply.send(self.begin_authenticated_hold(&client));
            }
            Command::Open {
                until,
                client,
                topic,
                hold,
                permit,
                reply,
            } => {
                if until <= Instant::now() {
                    let _ = reply.send(Err(transport_error()));
                    return true;
                }
                if !self.connections.get(&client.conn).is_some_and(|c| {
                    c.key == client.key
                        && c.role == Role::Primary
                        && c.eligible.load(Ordering::Acquire)
                }) {
                    let _ = reply.send(Err(transport_error()));
                    return true;
                }
                if let Some(guard) = self.new_guard(client.conn, permit, topic) {
                    let id = guard.id;
                    // Outbound request negotiations are productive. Topic hello
                    // becomes productive only after a shared membership check.
                    if !topic {
                        guard.mark_productive();
                    }
                    self.opens.insert(
                        id,
                        PendingOpen {
                            topic,
                            until: until.min(Instant::now() + CARRIER_PEER_LINE_WAIT),
                            reply,
                            guard,
                        },
                    );
                    self.swarm.behaviour_mut().carrier.open(
                        client.key.peer_id,
                        client.conn,
                        Open {
                            id,
                            protocol: if hold {
                                handler::HOLD
                            } else if topic {
                                handler::TOPIC
                            } else {
                                handler::REQUEST
                            },
                        },
                    );
                }
            }
            Command::Failed { key, conn, reply } => {
                if self.connections.get(&conn).is_some_and(|c| c.key != key) {
                    let _ = reply.send(Err(transport_error()));
                    return true;
                }
                // Retirement owns healthy stream draining. A stale client open
                // refusal grants no authority to kill another caller's stream.
                match self.connections.get(&conn).map(|c| c.role) {
                    None | Some(Role::Failed) => {}
                    Some(Role::Retired) => {
                        self.cancel_queued_opens(conn);
                        if let Some(c) = self.connections.get_mut(&conn) {
                            c.eligible.store(false, Ordering::Release);
                        }
                    }
                    _ => self.fail(conn).await,
                }
                let _ = reply.send(Ok(()));
            }
            Command::Register {
                namespace,
                server,
                ttl,
                reply,
            } => {
                match publish_namespace(
                    &mut self.swarm.behaviour_mut().rendezvous,
                    namespace.clone(),
                    server,
                    Some(ttl),
                ) {
                    Ok(()) => {
                        self.registrations.insert((server, namespace), reply);
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error.into()));
                    }
                }
            }
            Command::Discover {
                key,
                server,
                namespace,
                until,
                reply,
            } => {
                if self.discovery.is_some() {
                    let _ = reply.send(Err(transport_error()));
                } else {
                    self.swarm.behaviour_mut().rendezvous.discover(
                        Some(namespace.clone()),
                        None,
                        Some(8),
                        server,
                    );
                    self.discovery = Some(Discovery {
                        key,
                        server,
                        namespace,
                        until,
                        pages: 0,
                        rows: 0,
                        reply,
                    });
                }
            }
        }
        true
    }
    async fn event(
        &mut self,
        event: SwarmEvent<BehaviourEvent>,
        ready: &mut Option<oneshot::Sender<Result<Libp2pPeerAddr>>>,
    ) {
        self.drain_lifecycle();
        #[cfg(test)]
        match &event {
            SwarmEvent::IncomingConnection { connection_id, .. } => self
                .endpoint
                .observations
                .push(observe::Event::Incoming(*connection_id)),
            SwarmEvent::IncomingConnectionError { connection_id, .. }
            | SwarmEvent::ConnectionClosed { connection_id, .. } => self
                .endpoint
                .observations
                .push(observe::Event::Terminal(*connection_id)),
            SwarmEvent::ConnectionEstablished {
                peer_id,
                connection_id,
                ..
            } => self
                .endpoint
                .observations
                .push(observe::Event::Established(*peer_id, *connection_id)),
            _ => {}
        }
        match event {
            SwarmEvent::ListenerError { error, .. } => {
                if let Some(ready) = ready.take() {
                    let _ = ready.send(Err(error.into()));
                }
            }
            SwarmEvent::NewListenAddr { address, .. }
                if self.external.len() < 8
                    && identity::valid_addr(&address, self.endpoint.key.peer_id)
                    && self.external.insert(address.clone()) =>
            {
                self.swarm.add_external_address(address.clone());
                self.endpoint.state.lock().await.address = Some(Libp2pPeerAddr {
                    key: self.endpoint.key,
                    addrs: vec![address.clone()],
                });
                if let Some(ready) = ready.take() {
                    let _ = ready.send(Ok(Libp2pPeerAddr {
                        key: self.endpoint.key,
                        addrs: vec![address],
                    }));
                }
            }
            SwarmEvent::ConnectionEstablished {
                peer_id,
                connection_id: id,
                endpoint,
                ..
            } => {
                let Ok(key) = Libp2pPeerKey::from_peer_id(peer_id) else {
                    self.close(id);
                    self.dial_failed(id);
                    return;
                };
                if self.dials.get(&id).is_some_and(|p| p.key != key) {
                    self.close(id);
                    self.dial_failed(id);
                    return;
                }
                let dialer = if matches!(endpoint, ConnectedPoint::Dialer { .. }) {
                    self.endpoint.key.peer_id
                } else {
                    peer_id
                };
                let old = self.primary(peer_id);
                let role = match old {
                    None => Role::Primary,
                    Some(old)
                        if self.connections[&old].dialer != dialer
                            && self.connections[&old].dialer > dialer =>
                    {
                        Role::StandbyRetire
                    }
                    _ => Role::StandbyCandidate,
                };
                let activity = self.swarm.behaviour().carrier.activity[&id].clone();
                let now = Instant::now();
                self.connections.insert(
                    id,
                    Connection {
                        key,
                        dialer,
                        established: now,
                        last_ping: None,
                        role,
                        eligible: Arc::new(AtomicBool::new(role == Role::Primary)),
                        activity,
                        streams: HashSet::new(),
                        topic_streams: HashSet::new(),
                        productive: HashSet::new(),
                        ping_failures: 0,
                        idle: Some(
                            now + if dialer == self.endpoint.key.peer_id {
                                IDLE_CONN_TIMEOUT
                            } else {
                                CARRIER_PEER_LINE_WAIT
                            },
                        ),
                        retire_at: None,
                        grace: Duration::ZERO,
                    },
                );
                self.endpoint
                    .state
                    .lock()
                    .await
                    .register_connection(peer_id, id, role);
                if role == Role::Primary {
                    {
                        let mut state = self.endpoint.state.lock().await;
                        state.promote(peer_id, id);
                        state.refresh_peers().await;
                    }
                    self.open_needed_topics(true).await;
                }
                if let Some(pending) = self.dials.remove(&id) {
                    // A waiting new connection is published only once selected.
                    if role == Role::Primary {
                        for reply in pending.replies {
                            let _ = reply.send(Ok(self.client(id)));
                        }
                    } else {
                        self.dials.insert(id, pending);
                    }
                }
            }
            SwarmEvent::ConnectionClosed {
                peer_id,
                connection_id,
                ..
            } => {
                self.fail(connection_id).await;
                self.connections.remove(&connection_id);
                self.closed_at.remove(&peer_id);
                self.dial_failed(connection_id);
            }
            SwarmEvent::OutgoingConnectionError { connection_id, .. } => {
                self.dial_failed(connection_id)
            }
            SwarmEvent::Behaviour(BehaviourEvent::Ping(event)) => {
                // A hold keeps the dial from going idle. It is not a stream, so
                // a failed ping still evicts that connection. An open request
                // or topic stream is the call in progress.
                if event.result.is_err() {
                    // One miss leaves a request in progress alone. A topic-only
                    // connection has no request to protect, so the next miss closes it.
                    let close = self
                        .connections
                        .get_mut(&event.connection)
                        .is_some_and(|c| {
                            c.ping_failures = c.ping_failures.saturating_add(1);
                            let topic_only = !c.streams.is_empty()
                                && c.streams.iter().all(|id| c.topic_streams.contains(id));
                            c.streams.is_empty() || (topic_only && c.ping_failures >= 2)
                        });
                    if close {
                        self.fail(event.connection).await;
                    }
                } else if let Some(c) = self.connections.get_mut(&event.connection) {
                    c.ping_failures = 0;
                    let now = Instant::now();
                    c.last_ping = Some(now);
                    let role = c.role;
                    if role == Role::StandbyCandidate {
                        self.promote(event.connection).await;
                    } else if role == Role::Primary {
                        let retirees: Vec<_> = self
                            .connections
                            .iter()
                            .filter(|(_, c)| {
                                c.key.peer_id == event.peer
                                    && c.role == Role::StandbyRetire
                                    && c.last_ping.is_some_and(|ping| ping >= c.established)
                            })
                            .map(|(id, _)| *id)
                            .collect();
                        for id in retirees {
                            self.cancel_queued_opens(id);
                            let c = self.connections.get_mut(&id).expect("Carrier standby");
                            c.eligible.store(false, Ordering::Release);
                            c.role = Role::Retired;
                            c.grace = CROSS_DIAL_RETIRE_GRACE;
                            if c.streams.is_empty() {
                                c.retire_at = Some(now + c.grace);
                            }
                            {
                                let mut state = self.endpoint.state.lock().await;
                                state.remove_connection(id);
                                state.refresh_peers().await;
                            }
                        }
                    }
                }
                self.resolve_selected_dials();
            }
            SwarmEvent::Behaviour(BehaviourEvent::Carrier((
                peer,
                conn,
                HandlerEvent::Outbound {
                    admitted,
                    id,
                    result,
                },
            ))) => {
                if let Some(open) = self.opens.remove(&id) {
                    if open.guard.conn != conn {
                        let _ = open.reply.send(Err(transport_error()));
                        return;
                    }
                    if open.topic
                        && !self
                            .connections
                            .get(&conn)
                            .is_some_and(|c| c.role == Role::Primary)
                    {
                        let _ = open.reply.send(Err(transport_error()));
                        return;
                    }
                    let result = result.map(|inner| TrackedStream {
                        inner,
                        parsed: Arc::new(AtomicBool::new(!open.topic)),
                        initial_wait: open.topic.then(|| {
                            Box::pin(tokio::time::sleep_until(admitted + CARRIER_PEER_LINE_WAIT))
                        }),
                        guard: open.guard,
                    });
                    let _ = open.reply.send(result);
                }
                let _ = peer;
            }
            SwarmEvent::Behaviour(BehaviourEvent::Carrier((
                peer,
                conn,
                HandlerEvent::Inbound {
                    admitted,
                    stream,
                    class,
                    permit,
                },
            ))) => {
                if let Some(guard) =
                    self.new_guard(conn, permit, class == handler::StreamClass::Topic)
                {
                    let tracked = TrackedStream {
                        inner: stream,
                        parsed: Arc::new(AtomicBool::new(false)),
                        initial_wait: Some(Box::pin(tokio::time::sleep_until(
                            admitted + CARRIER_PEER_LINE_WAIT,
                        ))),
                        guard,
                    };
                    match class {
                        handler::StreamClass::Topic => self.spawn_topic(peer, conn, tracked, false),
                        handler::StreamClass::Request => self.spawn_request(peer, conn, tracked),
                    }
                }
            }
            SwarmEvent::Behaviour(BehaviourEvent::Rendezvous(event)) => self.rendezvous(event),
            _ => {}
        }
    }
    fn resolve_selected_dials(&mut self) {
        let ready: Vec<_> = self
            .dials
            .iter()
            .filter_map(|(id, p)| self.primary(p.key.peer_id).map(|primary| (*id, primary)))
            .collect();
        for (id, primary) in ready {
            if let Some(p) = self.dials.remove(&id) {
                for reply in p.replies {
                    let _ = reply.send(Ok(self.client(primary)));
                }
            }
        }
    }
    fn rendezvous(&mut self, event: libp2p::rendezvous::client::Event) {
        use libp2p::rendezvous::client::Event;
        match &event {
            Event::Registered {
                rendezvous_node,
                namespace,
                ..
            } => {
                if let Some(reply) = self
                    .registrations
                    .remove(&(*rendezvous_node, namespace.clone()))
                {
                    let _ = reply.send(Ok(()));
                }
            }
            Event::RegisterFailed {
                rendezvous_node,
                namespace,
                error,
            } => {
                if let Some(reply) = self
                    .registrations
                    .remove(&(*rendezvous_node, namespace.clone()))
                {
                    let err = anyhow::anyhow!("Carrier rendezvous register failed: {error:?}")
                        .context(CarrierTransportFailure);
                    let _ = reply.send(Err(err));
                }
            }
            Event::DiscoverFailed {
                rendezvous_node, ..
            } if self
                .discovery
                .as_ref()
                .is_some_and(|d| d.server == *rendezvous_node) =>
            {
                if let Some(pending) = self.discovery.take() {
                    let _ = pending.reply.send(Err(transport_error()));
                }
            }
            _ => {}
        }
        if let libp2p::rendezvous::client::Event::Discovered {
            rendezvous_node,
            registrations,
            cookie,
        } = event
        {
            let Some(mut pending) = self.discovery.take() else {
                return;
            };
            if rendezvous_node != pending.server {
                self.discovery = Some(pending);
                return;
            }
            if registrations.len() > 8 || pending.rows.saturating_add(registrations.len()) > 32 {
                let _ = pending.reply.send(Err(transport_error()));
                return;
            }
            pending.pages += 1;
            pending.rows += registrations.len();
            for row in &registrations {
                if row.namespace != pending.namespace || row.record.peer_id() != pending.key.peer_id
                {
                    continue;
                }
                if Libp2pPeerKey::from_peer_id(row.record.peer_id()).ok() != Some(pending.key) {
                    continue;
                }
                let addrs = row.record.addresses();
                if row.ttl > 0
                    && row.ttl <= 259200
                    && !addrs.is_empty()
                    && addrs.len() <= 8
                    && addrs
                        .iter()
                        .all(|a| identity::valid_addr(a, pending.key.peer_id))
                {
                    self.cache_discovery(pending.key, addrs.to_vec(), row.ttl);
                    let _ = pending.reply.send(Ok(addrs.to_vec()));
                    return;
                }
            }
            if registrations.is_empty()
                || pending.pages >= 4
                || pending.rows >= 32
                || Instant::now() >= pending.until
            {
                let _ = pending.reply.send(Err(transport_error()));
            } else {
                self.swarm.behaviour_mut().rendezvous.discover(
                    Some(pending.namespace.clone()),
                    Some(cookie),
                    Some(8),
                    pending.server,
                );
                self.discovery = Some(pending);
            }
        }
    }
    async fn maintain(&mut self) {
        self.drain_lifecycle();
        let now = Instant::now();
        let deferred = std::mem::take(&mut self.deferred);
        for (addr, until, close_at, reply) in deferred {
            let blocked = self
                .connections
                .values()
                .any(|c| c.key == addr.key && c.role == Role::Failed);
            if !blocked {
                self.dial(addr, until, reply);
            } else if now >= until || now >= close_at {
                let _ = reply.send(Err(transport_error()));
            } else {
                self.deferred.push((addr, until, close_at, reply));
            }
        }
        self.registrations.retain(|_, reply| !reply.is_closed());
        let close: Vec<_> = self
            .connections
            .iter()
            .filter(|(_, c)| {
                (c.role != Role::Failed
                    && c.productive.is_empty()
                    && c.idle.is_some_and(|at| now >= at))
                    || (c.role == Role::Retired
                        && c.streams.is_empty()
                        && c.retire_at.is_some_and(|at| now >= at))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in close {
            self.fail(id).await;
        }
        let expired: Vec<_> = self
            .dials
            .iter()
            .filter(|(_, p)| now >= p.until)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.dial_failed(id);
            self.close(id);
        }
        self.opens
            .retain(|_, p| now < p.until && !p.reply.is_closed());
        if self.discovery.as_ref().is_some_and(|d| now >= d.until) {
            if let Some(pending) = self.discovery.take() {
                let _ = pending.reply.send(Err(transport_error()));
            }
        }
        self.resolve_selected_dials();
        self.open_needed_topics(false).await;
    }
    async fn open_needed_topics(&mut self, only_higher: bool) {
        let local = self.endpoint.key.peer_id;
        // Open at most one topic stream on each selected connection.
        let peers: Vec<_> = self
            .connections
            .iter()
            .filter(|(_, c)| c.role == Role::Primary && (!only_higher || local > c.key.peer_id))
            .map(|(id, c)| (*id, c.key.peer_id))
            .collect();
        for (conn, peer) in peers {
            let begin = self.endpoint.state.lock().await.begin_open(peer);
            if let Some(generation) = begin {
                let endpoint = self.endpoint.clone();
                let client = self.client(conn);
                let tx = self.lifecycle_tx.clone();
                self.spawn_task(conn, async move {
                    match endpoint.open(&client, true).await {
                        Ok(stream) => {
                            topic::run(
                                endpoint.state.clone(),
                                peer,
                                conn,
                                stream,
                                true,
                                Some(generation),
                                tx,
                            )
                            .await;
                        }
                        Err(_) => endpoint.state.lock().await.open_failed(peer, generation),
                    }
                });
            }
        }
    }
    fn spawn_topic(
        &mut self,
        peer: PeerId,
        conn: ConnectionId,
        stream: TrackedStream,
        outbound: bool,
    ) {
        if !self
            .connections
            .get(&conn)
            .is_some_and(|c| !matches!(c.role, Role::Retired | Role::Failed))
        {
            return;
        }
        let state = self.endpoint.state.clone();
        let tx = self.lifecycle_tx.clone();
        self.spawn_task(conn, async move {
            topic::run(state, peer, conn, stream, outbound, None, tx).await;
        });
    }
    fn spawn_request(&mut self, peer: PeerId, conn: ConnectionId, stream: TrackedStream) {
        let Ok(key) = Libp2pPeerKey::from_peer_id(peer) else {
            return;
        };
        let Ok(mut transport) = key.observation() else {
            return;
        };
        let state = self.endpoint.state.clone();
        let data_dir = self.data_dir.clone();
        let registry = self.registry.clone();
        let signing_key = self.signing_key.clone();
        let browser_exit_network = self.browser_exit_network.clone();
        let hooks = Libp2pPeerRequestHooks {
            parsed: stream.parsed.clone(),
            productive: stream.guard.productive.clone(),
            activity: stream.guard.activity.clone(),
            id: stream.guard.id,
            conn,
            tx: self.lifecycle_tx.clone(),
            signing_key,
            browser_exit_network,
        };
        let tx = self.lifecycle_tx.clone();
        self.spawn_task(conn, async move {
            transport.did_messages = Some(state.lock().await.did_messages.clone());
            let (recv, mut send) = tokio::io::split(stream.compat());
            if handle_file_stream(
                &mut send,
                recv,
                key,
                peer_receive::CarrierPeerRequestContext {
                    data_dir: &data_dir,
                    provider_registry: Some(registry),
                    transport: &transport,
                    hooks: &hooks,
                },
            )
            .await
            .is_err()
            {
                let _ = tx.send(Lifecycle::Invalid(conn));
            }
        });
    }
    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        ready: oneshot::Sender<Result<Libp2pPeerAddr>>,
    ) {
        let mut ready = Some(ready);
        let mut tick =
            tokio::time::interval(Duration::from_millis(if cfg!(test) { 10 } else { 100 }));
        loop {
            tokio::select! {
                event = self.swarm.next() => if let Some(event) = event { self.event(event, &mut ready).await; } else { break; },
                command = commands.recv() => if let Some(command) = command { if !self.command(command).await { break; } } else { break; },
                event = self.lifecycle.recv() => if let Some(event) = event { self.lifecycle(event); },
                _ = tick.tick() => self.maintain().await,
                finished = self.tasks.join_next_with_id(), if !self.tasks.is_empty() => self.finished_task(finished),
            }
        }
        for c in self.connections.values() {
            c.eligible.store(false, Ordering::Release);
        }
        {
            let mut state = self.endpoint.state.lock().await;
            state.clear();
            state.refresh_peers().await;
        }
        self.tasks.abort_all();
        while let Some(finished) = self.tasks.join_next_with_id().await {
            self.finished_task(Some(finished));
        }
    }
}

struct Libp2pPeerRequestHooks {
    parsed: Arc<AtomicBool>,
    productive: Arc<AtomicBool>,
    activity: Arc<Activity>,
    id: u64,
    conn: ConnectionId,
    tx: mpsc::UnboundedSender<Lifecycle>,
    signing_key: Option<ed25519_dalek::SigningKey>,
    browser_exit_network: Option<crate::collaboration_network::VerifiedCollaborationNetworkProfile>,
}
#[async_trait::async_trait]
impl peer_receive::CarrierPeerRequestHooks<Libp2pPeerKey, SendHalf, RecvHalf>
    for Libp2pPeerRequestHooks
{
    fn productive(&self) -> Box<dyn Send + Sync> {
        self.parsed.store(true, Ordering::Release);
        if !self.productive.swap(true, Ordering::AcqRel) {
            self.activity.count.fetch_add(1, Ordering::AcqRel);
            self.activity.waker.wake();
            let _ = self.tx.send(Lifecycle::Productive(self.conn, self.id));
        }
        Box::new(ProductiveGuard {
            active: self.productive.clone(),
            activity: self.activity.clone(),
            tx: self.tx.clone(),
            conn: self.conn,
            id: self.id,
        })
    }
    async fn finish(&self, send: &mut SendHalf, _: bool) -> Result<()> {
        tokio::time::timeout(file_transfer::IDLE_TIMEOUT, send.shutdown()).await??;
        Ok(())
    }
    async fn invoke(
        &self,
        registry: Arc<ProviderRegistry>,
        data_dir: &Path,
        _: Libp2pPeerKey,
        data: &serde_json::Value,
        transport: &CarrierTransportObservation,
    ) -> Result<serde_json::Value> {
        if matches!(data["target"].as_str(), Some("model" | "browser-engine")) {
            return Ok(
                serde_json::json!({"ok":false,"code":"unauthorized_provider_target","error":"target requires the Iroh Carrier adapter"}),
            );
        }
        carrier_provider_invoke_registry(
            &registry,
            data,
            transport,
            CarrierProviderCaller::Peer {
                data_dir,
                network: self.browser_exit_network.as_ref(),
            },
            self.signing_key
                .as_ref()
                .filter(|_| data["target"] == "content" && data["operation"] == "fetch"),
        )
        .await
    }
    async fn serve(
        &self,
        _: &peer_receive::CarrierPeerRequestContext<'_, Self>,
        _: Libp2pPeerKey,
        _: CarrierMessage,
        send: &mut SendHalf,
        _: RecvHalf,
        _: Vec<u8>,
    ) -> Result<()> {
        peer_receive::reply::<Libp2pPeerKey, SendHalf, RecvHalf, Self>(send, &serde_json::json!({"ok":false,"code":"unauthorized_provider_target","error":"operation requires the Iroh Carrier adapter"}), self).await
    }
}

pub struct Libp2pCarrierProviderInvoker {
    endpoint: Libp2pEndpoint,
    registry: Weak<ProviderRegistry>,
    clients: Mutex<BTreeMap<Libp2pPeerKey, Arc<Libp2pClient>>>,
    routes: Mutex<BTreeMap<Libp2pPeerKey, RememberedPeerTicket<Libp2pPeerAddr>>>,
}
impl Libp2pCarrierProviderInvoker {
    pub fn new(endpoint: Libp2pEndpoint, registry: Weak<ProviderRegistry>) -> Self {
        Self {
            endpoint,
            registry,
            clients: Mutex::new(BTreeMap::new()),
            routes: Mutex::new(BTreeMap::new()),
        }
    }
}
#[async_trait::async_trait]
impl CarrierPeerRoute for Libp2pCarrierProviderInvoker {
    type Endpoint = Libp2pEndpoint;
    type Key = Libp2pPeerKey;
    type Addr = Libp2pPeerAddr;
    type Book = Libp2pAddressBook;
    type Client = Libp2pClient;
    type Send = SendHalf;
    type Recv = RecvHalf;
    fn did_key(did: &str) -> Option<Self::Key> {
        Libp2pPeerKey::from_did(did).ok()
    }
    fn ticket_addrs(ticket: &str) -> Vec<Self::Addr> {
        identity::decode_ticket(ticket)
    }
    fn addr_key(addr: &Self::Addr) -> Self::Key {
        addr.key
    }
    fn endpoint_key(endpoint: &Self::Endpoint) -> Self::Key {
        endpoint.key
    }
    fn observation(endpoint: &Self::Endpoint) -> Result<CarrierTransportObservation> {
        endpoint.key.observation()
    }
    fn endpoint(&self) -> Option<&Self::Endpoint> {
        Some(&self.endpoint)
    }
    fn book(&self) -> Option<&Self::Book> {
        Some(&self.endpoint.book)
    }
    fn registry(&self) -> &Weak<ProviderRegistry> {
        &self.registry
    }
    fn clients(&self) -> &Mutex<BTreeMap<Self::Key, Arc<Self::Client>>> {
        &self.clients
    }
    fn routes(&self) -> &Mutex<BTreeMap<Self::Key, RememberedPeerTicket<Self::Addr>>> {
        &self.routes
    }
    async fn dial(
        endpoint: &Self::Endpoint,
        addr: Self::Addr,
        seconds: u64,
    ) -> Result<Self::Client> {
        endpoint.dial(addr, seconds).await
    }
    fn client_key(client: &Self::Client) -> [u8; 32] {
        client.key.ed25519
    }
    fn client_usable(client: &Self::Client) -> bool {
        client.eligible.load(Ordering::Acquire)
    }
    type Guard = Libp2pClientGuard;
    async fn guard_client(client: &Self::Client) -> Result<Self::Guard> {
        let (reply, result) = oneshot::channel();
        client
            .endpoint
            .commands
            .send(Command::Hold {
                client: client.clone(),
                reply,
            })
            .map_err(|_| transport_error())?;
        match tokio::time::timeout(CARRIER_PEER_LINE_WAIT, result).await {
            Ok(Ok(Ok(guard))) => Ok(guard),
            _ => Err(transport_error()),
        }
    }
    async fn transport_failed(client: &Self::Client) -> Result<()> {
        let (reply, result) = oneshot::channel();
        client
            .endpoint
            .commands
            .send(Command::Failed {
                key: client.key,
                conn: client.conn,
                reply,
            })
            .map_err(|_| transport_error())?;
        tokio::time::timeout(CARRIER_PEER_LINE_WAIT, result)
            .await
            .map_err(|_| transport_error())?
            .map_err(|_| transport_error())?
    }
    async fn open(client: &Self::Client) -> Result<(Self::Send, Self::Recv)> {
        let stream = client.endpoint.open(client, false).await?;
        let (recv, send) = tokio::io::split(stream.compat());
        Ok((send, recv))
    }
    async fn finish(send: &mut Self::Send) -> Result<()> {
        tokio::time::timeout(CARRIER_PEER_LINE_WAIT, send.shutdown()).await??;
        Ok(())
    }
}
#[async_trait::async_trait]
impl ProviderCarrierInvoker for Libp2pCarrierProviderInvoker {
    async fn remember_peer_ticket(
        &self,
        did: &str,
        ticket: &str,
    ) -> std::result::Result<(), ProviderError> {
        peer_route::Route(self)
            .remember_ticket_route(did, ticket)
            .await
    }
    async fn invoke_carrier_provider(
        &self,
        route: &ProviderCarrierRoute,
        invocation: &ProviderInvocation,
        request: serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        match route {
            ProviderCarrierRoute::ConnectTicket { .. } => Err(ProviderError::Unavailable(
                CONNECT_TICKET_ROUTE_UNAVAILABLE.into(),
            )),
            ProviderCarrierRoute::PeerDid {
                peer_did,
                reply_wait_ms,
                ..
            } => {
                peer_route::Route(self)
                    .invoke_peer_did(
                        peer_did,
                        reply_wait_ms,
                        carrier_route_timeout_secs(route),
                        invocation,
                        request,
                    )
                    .await
            }
        }
    }
}
pub use topic::Libp2pCarrierGossipProvider;
