//! Bounded topic generations, full membership and ordered promotion snapshots.
use super::*;
use libp2p::{swarm::ConnectionId, PeerId};
use tokio::sync::{watch, Notify};
const CONTROL_MAX: usize = 64 * 1024;
const MESSAGE_MAX: usize = GOSSIP_WIRE_MESSAGE_MAX_BYTES + 2048;
const QUEUE_FRAMES: usize = 32;
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FrameOut<'a> {
    Hello {
        v: u8,
        topics: &'a HashSet<String>,
    },
    Topics {
        topics: &'a HashSet<String>,
    },
    Msg {
        topic: &'a str,
        body: &'a GossipMessage,
    },
}
#[derive(Debug)]
enum Frame {
    Hello(HashSet<String>),
    Topics(HashSet<String>),
    Msg(String, serde_json::Value),
}
fn frame_bytes(frame: FrameOut<'_>) -> Result<Arc<[u8]>> {
    match &frame {
        FrameOut::Hello { topics, .. } | FrameOut::Topics { topics } => {
            anyhow::ensure!(
                topics.len() <= MAX_TOPICS
                    && topics
                        .iter()
                        .all(|topic| validate_canonical_gossip_topic(topic).is_ok()),
                "Carrier outbound topic names"
            );
        }
        FrameOut::Msg { topic, body } => {
            anyhow::ensure!(
                validate_canonical_gossip_topic(topic).is_ok()
                    && serialize_gossip_wire_message(body).is_ok(),
                "Carrier outbound message bound"
            );
        }
    }
    let control = !matches!(&frame, FrameOut::Msg { .. });
    let payload = serde_json::to_vec(&frame)?;
    anyhow::ensure!(
        payload.len() <= if control { CONTROL_MAX } else { MESSAGE_MAX },
        "Carrier topic frame bound"
    );
    let mut bytes = Vec::with_capacity(payload.len() + 4);
    bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&payload);
    Ok(bytes.into())
}
fn topics(value: &serde_json::Value) -> Result<HashSet<String>> {
    let values = value.as_array().context("Carrier topic array")?;
    anyhow::ensure!(values.len() <= MAX_TOPICS, "Carrier topic count");
    values
        .iter()
        .map(|v| {
            let s = v.as_str().context("Carrier topic string")?;
            validate_canonical_gossip_topic(s).map_err(|e| anyhow::anyhow!(e))?;
            Ok(s.to_string())
        })
        .collect()
}
fn parse(payload: &[u8], initial: bool) -> Result<Frame> {
    let value: serde_json::Value = serde_json::from_slice(payload)?;
    let map = value.as_object().context("Carrier topic frame object")?;
    match map.get("type").and_then(|v| v.as_str()) {
        Some("hello")
            if initial
                && map.len() == 3
                && map.get("v").and_then(|v| v.as_u64()) == Some(1)
                && map.contains_key("topics") =>
        {
            Ok(Frame::Hello(topics(&map["topics"])?))
        }
        Some("topics")
            if !initial
                && map.len() == 2
                && map.contains_key("topics")
                && payload.len() <= CONTROL_MAX =>
        {
            Ok(Frame::Topics(topics(&map["topics"])?))
        }
        Some("msg")
            if !initial
                && map.len() == 3
                && map.contains_key("topic")
                && map.contains_key("body") =>
        {
            let topic = map["topic"].as_str().context("Carrier message topic")?;
            validate_canonical_gossip_topic(topic).map_err(|e| anyhow::anyhow!(e))?;
            Ok(Frame::Msg(topic.into(), map["body"].clone()))
        }
        _ => anyhow::bail!("Carrier topic frame fields"),
    }
}
async fn read_frame<R: tokio::io::AsyncRead + Unpin>(recv: &mut R, initial: bool) -> Result<Frame> {
    let mut prefix = [0; 4];
    if initial {
        tokio::time::timeout(CARRIER_PEER_LINE_WAIT, async {
            recv.read_exact(&mut prefix).await?;
            read_payload(recv, prefix, true).await
        })
        .await
        .context("Carrier topic hello deadline")?
    } else {
        recv.read_exact(&mut prefix[..1]).await?;
        tokio::time::timeout(CARRIER_PEER_LINE_WAIT, async {
            recv.read_exact(&mut prefix[1..]).await?;
            read_payload(recv, prefix, false).await
        })
        .await
        .context("Carrier topic partial frame deadline")?
    }
}
async fn read_payload<R: tokio::io::AsyncRead + Unpin>(
    recv: &mut R,
    prefix: [u8; 4],
    initial: bool,
) -> Result<Frame> {
    let len = u32::from_be_bytes(prefix) as usize;
    anyhow::ensure!(
        len <= if initial { CONTROL_MAX } else { MESSAGE_MAX },
        "Carrier topic allocation bound"
    );
    let mut payload = vec![0; len];
    recv.read_exact(&mut payload).await?;
    parse(&payload, initial)
}
struct Session {
    conn: ConnectionId,
    outbound: bool,
    remote: HashSet<String>,
    tx: mpsc::Sender<Arc<[u8]>>,
    cancel: watch::Sender<bool>,
    changed: Arc<Notify>,
    idle: Option<Instant>,
    active: bool,
    activity: Arc<Activity>,
    productive: Arc<AtomicBool>,
    lifecycle: mpsc::UnboundedSender<Lifecycle>,
    id: u64,
    guard: Option<ProductiveGuard>,
}
impl Session {
    fn productive(&mut self, shared: bool) {
        if shared && self.guard.is_none() {
            if !self.productive.swap(true, Ordering::AcqRel) {
                self.activity.count.fetch_add(1, Ordering::AcqRel);
                self.activity.waker.wake();
                let _ = self
                    .lifecycle
                    .send(Lifecycle::Productive(self.conn, self.id));
            }
            self.guard = Some(ProductiveGuard {
                active: self.productive.clone(),
                activity: self.activity.clone(),
                tx: self.lifecycle.clone(),
                conn: self.conn,
                id: self.id,
            });
        } else if !shared {
            self.guard.take();
        }
        if shared {
            self.idle = None;
        } else if self.idle.is_none() {
            self.idle = Some(Instant::now() + CARRIER_PEER_LINE_WAIT);
        }
        self.changed.notify_one();
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.cancel.send(true);
    }
}
#[derive(Default)]
pub(super) struct State {
    pub local: Option<PeerId>,
    pub address: Option<Libp2pPeerAddr>,
    pub joined: HashSet<String>,
    pub buffers: Arc<Mutex<HashMap<String, TopicBuffer>>>,
    pub cursors: Mutex<HashMap<(String, String), GossipConsumerCursor>>,
    pub peers: Mutex<Vec<String>>,
    pub topic_peers: Mutex<HashMap<String, HashSet<String>>>,
    pub did_messages: Arc<StdMutex<Vec<DidMessageRecord>>>,
    sessions: HashMap<(PeerId, u64), Session>,
    pending: HashMap<(PeerId, u64), (ConnectionId, watch::Sender<bool>)>,
    selected: HashMap<PeerId, u64>,
    primary: HashMap<PeerId, ConnectionId>,
    opening: HashMap<PeerId, u64>,
    /// Connected peers whose last topic set was disjoint in this local membership.
    disjoint: HashSet<PeerId>,
    connections: HashMap<ConnectionId, (PeerId, Role)>,
    next_generation: u64,
    ready: Arc<Notify>,
}
impl State {
    pub fn new(local: PeerId) -> Self {
        Self {
            local: Some(local),
            ..Self::default()
        }
    }
    pub fn clear(&mut self) {
        for (_, cancel) in self.pending.values() {
            let _ = cancel.send(true);
        }
        self.pending.clear();
        self.sessions.clear();
        self.selected.clear();
        self.opening.clear();
        self.disjoint.clear();
        self.connections.clear();
        self.primary.clear();
        self.ready.notify_waiters();
    }
    pub fn register_connection(&mut self, peer: PeerId, conn: ConnectionId, role: Role) {
        self.connections.insert(conn, (peer, role));
    }
    fn topic_connection_live(&self, conn: ConnectionId) -> bool {
        self.connections.get(&conn).is_some_and(|(_, role)| {
            matches!(
                role,
                Role::Primary | Role::StandbyCandidate | Role::StandbyRetire
            )
        })
    }
    pub fn remove_connection(&mut self, conn: ConnectionId) {
        if let Some((peer, _)) = self.connections.remove(&conn) {
            if !self.connections.values().any(|(p, _)| *p == peer) {
                self.disjoint.remove(&peer);
            }
        }
        self.pending.retain(|_, (id, cancel)| {
            if *id == conn {
                let _ = cancel.send(true);
                false
            } else {
                true
            }
        });
        self.sessions.retain(|_, s| s.conn != conn);
        self.selected
            .retain(|peer, g| self.sessions.contains_key(&(*peer, *g)));
        self.primary.retain(|_, id| *id != conn);
        self.ready.notify_waiters();
    }
    pub fn promote(&mut self, peer: PeerId, conn: ConnectionId) {
        for (id, (p, role)) in &mut self.connections {
            if *p == peer && *id != conn {
                *role = Role::Retired;
            }
        }
        self.connections.insert(conn, (peer, Role::Primary));
        self.primary.insert(peer, conn);
        self.pending.retain(|(p, _), (id, cancel)| {
            if *p == peer && *id != conn {
                let _ = cancel.send(true);
                false
            } else {
                true
            }
        });
        let generation = self
            .sessions
            .iter()
            .filter(|((p, _), s)| *p == peer && s.conn == conn)
            .map(|((_, g), _)| *g)
            .max();
        if let Some(generation) = generation {
            self.activate(peer, generation);
        }
        let selected = self.selected.get(&peer).copied();
        self.sessions.retain(|(p, g), s| {
            if *p != peer {
                return true;
            }
            selected == Some(*g) && s.conn == conn
        });
        self.selected
            .retain(|peer, g| self.sessions.contains_key(&(*peer, *g)));
    }
    fn activate(&mut self, peer: PeerId, generation: u64) {
        let queued = frame_bytes(FrameOut::Topics {
            topics: &self.joined,
        })
        .ok()
        .is_some_and(|frame| {
            self.sessions
                .get(&(peer, generation))
                .is_some_and(|s| s.tx.try_send(frame).is_ok())
        });
        if !queued {
            self.sessions.remove(&(peer, generation));
            if self.selected.get(&peer) == Some(&generation) {
                self.selected.remove(&peer);
            }
            return;
        }
        if let Some(old) = self.selected.insert(peer, generation) {
            if old != generation {
                self.sessions.remove(&(peer, old));
            }
        }
        if let Some(s) = self.sessions.get_mut(&(peer, generation)) {
            s.active = true;
            s.productive(!s.remote.is_disjoint(&self.joined));
        }
    }
    fn allocate_generation(&mut self) -> Option<u64> {
        self.next_generation = self.next_generation.checked_add(1)?;
        Some(self.next_generation)
    }
    pub fn begin_open(&mut self, peer: PeerId) -> Option<u64> {
        if self.joined.is_empty()
            || self.disjoint.contains(&peer)
            || self.selected.contains_key(&peer)
            || self.opening.contains_key(&peer)
            || self.pending.keys().any(|(p, _)| *p == peer)
        {
            return None;
        }
        let generation = self.allocate_generation()?;
        self.opening.insert(peer, generation);
        Some(generation)
    }
    pub fn open_failed(&mut self, peer: PeerId, generation: u64) {
        if self.opening.get(&peer) == Some(&generation) {
            self.opening.remove(&peer);
        }
    }
    pub fn membership(&mut self) {
        // Membership changes permit one fresh probe for peers without a session.
        self.disjoint.clear();
        let Ok(frame) = frame_bytes(FrameOut::Topics {
            topics: &self.joined,
        }) else {
            self.clear();
            return;
        };
        self.sessions.retain(|(peer, _), s| {
            if s.active && s.tx.try_send(frame.clone()).is_err() {
                return false;
            }
            let shared = !s.remote.is_disjoint(&self.joined);
            if !shared {
                self.disjoint.insert(*peer);
            }
            s.productive(shared);
            true
        });
        self.selected
            .retain(|peer, g| self.sessions.contains_key(&(*peer, *g)));
    }
    fn observe_topics(&mut self, peer: PeerId, remote: &HashSet<String>) -> bool {
        let shared = !remote.is_disjoint(&self.joined);
        if shared {
            self.disjoint.remove(&peer);
        } else {
            self.disjoint.insert(peer);
        }
        shared
    }
    pub async fn refresh_peers(&self) {
        *self.peers.lock().await = self
            .selected
            .keys()
            .filter_map(|peer| {
                Libp2pPeerKey::from_peer_id(*peer)
                    .ok()
                    .map(Libp2pPeerKey::did)
            })
            .collect();
        let mut peers = self.topic_peers.lock().await;
        peers.clear();
        for (peer, g) in &self.selected {
            if let Some(s) = self.sessions.get(&(*peer, *g)) {
                if let Ok(key) = Libp2pPeerKey::from_peer_id(*peer) {
                    for topic in s.remote.intersection(&self.joined) {
                        peers.entry(topic.clone()).or_default().insert(key.did());
                    }
                }
            }
        }
        self.ready.notify_waiters();
    }
    fn broadcast(&mut self, topic: &str, msg: &GossipMessage) -> usize {
        let Ok(frame) = frame_bytes(FrameOut::Msg { topic, body: msg }) else {
            return 0;
        };
        let mut sent = 0;
        let mut failed = Vec::new();
        for (peer, g) in &self.selected {
            if let Some(s) = self.sessions.get(&(*peer, *g)) {
                if s.active && s.remote.contains(topic) {
                    if s.tx.try_send(frame.clone()).is_ok() {
                        sent += 1;
                    } else {
                        failed.push((*peer, *g));
                    }
                }
            }
        }
        for (peer, g) in failed {
            self.sessions.remove(&(peer, g));
            self.selected.remove(&peer);
        }
        sent
    }
}

fn is_stream_close(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
            )
        })
    })
}

struct RunMeta {
    peer: PeerId,
    conn: ConnectionId,
    id: u64,
    parsed: Arc<AtomicBool>,
    activity: Arc<Activity>,
    productive: Arc<AtomicBool>,
    outbound: bool,
    opening: Option<u64>,
}

pub(super) async fn run(
    state: Arc<Mutex<State>>,
    peer: PeerId,
    conn: ConnectionId,
    stream: TrackedStream,
    outbound: bool,
    opening: Option<u64>,
    lifecycle: mpsc::UnboundedSender<Lifecycle>,
) {
    let meta = RunMeta {
        peer,
        conn,
        id: stream.guard.id,
        parsed: stream.parsed.clone(),
        activity: stream.guard.activity.clone(),
        productive: stream.guard.productive.clone(),
        outbound,
        opening,
    };
    run_io(state, meta, stream.compat(), lifecycle).await;
}

async fn run_io<S>(
    state: Arc<Mutex<State>>,
    meta: RunMeta,
    io: S,
    lifecycle: mpsc::UnboundedSender<Lifecycle>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite,
{
    let RunMeta {
        peer,
        conn,
        id,
        parsed,
        activity,
        productive,
        outbound,
        opening,
    } = meta;
    let (mut recv, mut send) = tokio::io::split(io);
    let (tx, mut frames) = mpsc::channel::<Arc<[u8]>>(QUEUE_FRAMES);
    let (cancel, mut cancelled) = watch::channel(false);
    let changed = Arc::new(Notify::new());
    let generation;
    {
        let mut s = state.lock().await;
        generation = match opening {
            Some(g) => g,
            None => match s.allocate_generation() {
                Some(g) => g,
                None => return,
            },
        };
        if !s.topic_connection_live(conn) {
            if let Some(g) = opening {
                s.open_failed(peer, g);
            }
            return;
        }
        let Ok(hello) = frame_bytes(FrameOut::Hello {
            v: 1,
            topics: &s.joined,
        }) else {
            if let Some(g) = opening {
                s.open_failed(peer, g);
            }
            return;
        };
        if tx.try_send(hello).is_err() {
            if let Some(g) = opening {
                s.open_failed(peer, g);
            }
            return;
        }
        s.pending.insert((peer, generation), (conn, cancel.clone()));
    }
    let reader = async {
        let Frame::Hello(remote) = read_frame(&mut recv, true).await? else {
            anyhow::bail!("Carrier hello required");
        };
        parsed.store(true, Ordering::Release);
        {
            let mut s = state.lock().await;
            s.pending.remove(&(peer, generation));
            if let Some(g) = opening {
                s.open_failed(peer, g);
            }
            if !s.topic_connection_live(conn) {
                return Ok::<(), anyhow::Error>(());
            }
            let is_primary = s.primary.get(&peer) == Some(&conn);
            if is_primary {
                let wins = s
                    .selected
                    .get(&peer)
                    .and_then(|g| s.sessions.get(&(peer, *g)))
                    .is_none_or(|old| {
                        old.conn != conn
                            || old.outbound == outbound
                            || Some(outbound) == s.local.map(|local| local > peer)
                    });
                if !wins {
                    return Ok(());
                }
            }
            let shared = s.observe_topics(peer, &remote);
            let mut session = Session {
                conn,
                outbound,
                remote,
                tx,
                cancel,
                changed: changed.clone(),
                idle: Some(Instant::now() + CARRIER_PEER_LINE_WAIT),
                active: false,
                activity,
                productive,
                lifecycle: lifecycle.clone(),
                id,
                guard: None,
            };
            session.productive(shared);
            s.sessions.insert((peer, generation), session);
            if is_primary {
                s.activate(peer, generation);
            }
            s.refresh_peers().await;
        }
        loop {
            let frame = read_frame(&mut recv, false);
            tokio::pin!(frame);
            let received = loop {
                let idle = state
                    .lock()
                    .await
                    .sessions
                    .get(&(peer, generation))
                    .and_then(|s| s.idle);
                let deadline = idle.unwrap_or_else(|| Instant::now() + Duration::from_secs(86400));
                tokio::select! {
                    frame = &mut frame => break frame?,
                    _ = changed.notified() => {},
                    _ = tokio::time::sleep_until(deadline), if idle.is_some() => return Ok(()),
                }
            };
            let mut s = state.lock().await;
            match received {
                Frame::Topics(remote) => {
                    let shared = s.observe_topics(peer, &remote);
                    if let Some(session) = s.sessions.get_mut(&(peer, generation)) {
                        session.remote = remote;
                        session.productive(shared);
                    }
                    s.refresh_peers().await;
                }
                Frame::Msg(topic, body) => {
                    if s.selected.get(&peer) != Some(&generation)
                        || !s.joined.contains(&topic)
                        || !s
                            .sessions
                            .get(&(peer, generation))
                            .is_some_and(|session| session.remote.contains(&topic))
                    {
                        continue;
                    }
                    let mut buffers = s.buffers.lock().await;
                    let buffer = buffers.entry(topic).or_default();
                    buffer.remote_frames = buffer.remote_frames.wrapping_add(1);
                    if let Ok(msg) = serde_json::from_value::<GossipMessage>(body) {
                        if serialize_gossip_wire_message(&msg).is_ok() {
                            push_gossip_buffer_frame(
                                buffer,
                                msg,
                                GossipFrameHome::Direct(Libp2pPeerKey::from_peer_id(peer)?.did()),
                            );
                        }
                    }
                }
                Frame::Hello(_) => anyhow::bail!("Carrier duplicate hello"),
            }
        }
    };
    let writer = async {
        while let Some(frame) = frames.recv().await {
            tokio::time::timeout(CARRIER_PEER_LINE_WAIT, async {
                send.write_all(&frame).await?;
                send.flush().await
            })
            .await
            .context("Carrier topic frame write deadline")??;
        }
        Ok::<(), anyhow::Error>(())
    };
    let invalid = tokio::select! {
        result = reader => match result {
            Ok(()) => false,
            Err(err) => !is_stream_close(&err),
        },
        result = writer => match result {
            Ok(()) => false,
            Err(err) => !is_stream_close(&err),
        },
        _ = cancelled.changed() => false,
    };
    {
        let mut s = state.lock().await;
        s.pending.remove(&(peer, generation));
        s.sessions.remove(&(peer, generation));
        if s.selected.get(&peer) == Some(&generation) {
            s.selected.remove(&peer);
        }
        if let Some(g) = opening {
            s.open_failed(peer, g);
        }
        s.refresh_peers().await;
    }
    if invalid {
        let _ = lifecycle.send(Lifecycle::Invalid(conn));
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GossipJoinExactRequest {
    op: String,
    topic: String,
    peers: Vec<String>,
}

fn parse_libp2p_gossip_join_exact(
    request: &serde_json::Value,
) -> std::result::Result<(String, Vec<Libp2pPeerKey>), serde_json::Value> {
    let request: GossipJoinExactRequest =
        serde_json::from_value(request.clone()).map_err(|err| {
            serde_json::json!({
                "status": "error",
                "code": "invalid_request",
                "message": err.to_string()
            })
        })?;
    if request.op != "gossip_join_exact" || request.topic.is_empty() {
        return Err(gossip_cursor_error(
            "invalid_request",
            "gossip_join_exact requires its exact operation and a non-empty topic",
        ));
    }
    if validate_canonical_gossip_topic(&request.topic).is_err() {
        return Err(gossip_cursor_error(
            "invalid_topic",
            "topic must be canonical and within the topic bound",
        ));
    }
    if request.peers.len() > GOSSIP_JOIN_EXACT_MAX_PEERS {
        return Err(serde_json::json!({
            "status": "error",
            "code": "too_many_peers",
            "message": format!("peers must contain at most {GOSSIP_JOIN_EXACT_MAX_PEERS} entries")
        }));
    }
    let mut peers = Vec::with_capacity(request.peers.len());
    for peer in request.peers {
        let Ok(key) = Libp2pPeerKey::from_did(&peer) else {
            return Err(gossip_cursor_error(
                "invalid_peer",
                "every peer must be a canonical DID",
            ));
        };
        if key.did() != peer {
            return Err(gossip_cursor_error(
                "noncanonical_peer",
                "every peer must use the canonical DID",
            ));
        }
        if peers.contains(&key) {
            return Err(gossip_cursor_error(
                "duplicate_peer",
                "peers must not contain duplicates",
            ));
        }
        peers.push(key);
    }
    Ok((request.topic, peers))
}

fn topic_join_refusal(state: &State, topic: &str) -> Option<serde_json::Value> {
    if topic.is_empty() {
        return Some(gossip_cursor_error("missing_topic", "topic required"));
    }
    if validate_canonical_gossip_topic(topic).is_err() {
        return Some(gossip_cursor_error(
            "invalid_topic",
            "topic must be canonical",
        ));
    }
    if state.joined.contains(topic) {
        return Some(gossip_cursor_error("already_joined", "already joined"));
    }
    if state.joined.len() >= MAX_TOPICS {
        return Some(gossip_cursor_error(
            "too_many_topics",
            "topic limit reached",
        ));
    }
    None
}

async fn admit_joined_topic(
    state: &mut State,
    topic: &str,
) -> std::result::Result<serde_json::Value, ProviderError> {
    if let Some(error) = topic_join_refusal(state, topic) {
        return Ok(error);
    }
    state.joined.insert(topic.to_string());
    state
        .buffers
        .lock()
        .await
        .entry(topic.to_string())
        .or_default();
    state.membership();
    state.refresh_peers().await;
    Ok(serde_json::json!({"status":"ok","data":{"topic":topic}}))
}

pub struct Libp2pCarrierGossipProvider {
    pub(super) endpoint: Libp2pEndpoint,
}
impl Libp2pCarrierGossipProvider {
    pub fn new(endpoint: Libp2pEndpoint) -> Self {
        Self { endpoint }
    }
}
#[async_trait::async_trait]
impl Provider for Libp2pCarrierGossipProvider {
    async fn handle(
        &self,
        _: ResourceRequest,
    ) -> std::result::Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "use send_raw for peer operations".into(),
        ))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["peer"]
    }
    fn name(&self) -> &'static str {
        "carrier-gossip"
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        let op = request["op"].as_str().unwrap_or_default();
        if op == "remember_peer" {
            let addrs = identity::decode_ticket(request["ticket"].as_str().unwrap_or_default());
            if addrs.is_empty() {
                return Ok(gossip_cursor_error(
                    "invalid_ticket",
                    "Carrier ticket invalid",
                ));
            }
            let added: Vec<_> = addrs.iter().map(|addr| addr.key.did()).collect();
            for addr in addrs {
                self.endpoint.remember(addr);
            }
            return Ok(serde_json::json!({"status":"ok","data":{"added":added}}));
        }
        if op == "gossip_join_peers" {
            let topic = request["topic"].as_str().unwrap_or_default();
            if topic.is_empty() {
                return Ok(gossip_cursor_error("missing_topic", "topic required"));
            }
            if validate_canonical_gossip_topic(topic).is_err() {
                return Ok(gossip_cursor_error(
                    "invalid_topic",
                    "topic must be canonical",
                ));
            }
            {
                let state = self.endpoint.state.lock().await;
                if !state.joined.contains(topic) {
                    return Ok(gossip_cursor_error("not_joined", "not joined"));
                }
            }
            let Some(peers) = request["peers"].as_array() else {
                return Ok(gossip_cursor_error("invalid_peer", "peer list required"));
            };
            if peers.is_empty() {
                return Ok(gossip_cursor_error("missing_peers", "peers required"));
            }
            if peers.len() > 8 {
                return Ok(gossip_cursor_error("too_many_peers", "peer limit reached"));
            }
            for peer in peers {
                let key = Libp2pPeerKey::from_did(peer.as_str().unwrap_or_default())
                    .map_err(|_| ProviderError::Provider("invalid peer DID".into()))?;
                self.endpoint
                    .dial(key.into(), 2)
                    .await
                    .map_err(|_| ProviderError::Unavailable("Carrier peer unavailable".into()))?;
                let ready = {
                    let s = self.endpoint.state.lock().await;
                    if s.joined.is_empty() || s.selected.contains_key(&key.peer_id) {
                        None
                    } else {
                        Some(s.ready.clone())
                    }
                };
                if let Some(ready) = ready {
                    let _ = tokio::time::timeout(CARRIER_PEER_LINE_WAIT, async {
                        loop {
                            let notified = ready.notified();
                            tokio::pin!(notified);
                            notified.as_mut().enable();
                            {
                                let s = self.endpoint.state.lock().await;
                                if s.selected.contains_key(&key.peer_id)
                                    || !s.primary.contains_key(&key.peer_id)
                                {
                                    break;
                                }
                            }
                            notified.await;
                        }
                    })
                    .await;
                }
            }
            return Ok(serde_json::json!({"status":"ok","data":{"topic":topic}}));
        }
        if op == "gossip_join_exact" {
            let (topic, peers) = match parse_libp2p_gossip_join_exact(request) {
                Ok(parsed) => parsed,
                Err(error) => return Ok(error),
            };
            {
                let state = self.endpoint.state.lock().await;
                if let Some(error) = topic_join_refusal(&state, &topic) {
                    return Ok(error);
                }
            }
            for key in peers {
                if self.endpoint.dial(key.into(), 2).await.is_err() {
                    return Ok(gossip_cursor_error(
                        "peer_unavailable",
                        "gossip_join_exact peer is not dialable",
                    ));
                }
            }
            let mut state = self.endpoint.state.lock().await;
            return admit_joined_topic(&mut state, &topic).await;
        }
        let mut s = self.endpoint.state.lock().await;
        let topic = request["topic"].as_str().unwrap_or_default();
        match op {
            "get_ticket" => {
                let address = s.address.as_ref().ok_or_else(|| {
                    ProviderError::Unavailable("Carrier listener unavailable".into())
                })?;
                let ticket = identity::encode_ticket(address)
                    .map_err(|_| ProviderError::Provider("Carrier ticket invalid".into()))?;
                Ok(serde_json::json!({
                    "status": "ok",
                    "data": {"ticket": ticket, "node_id": self.endpoint.did()}
                }))
            }
            "init" => Ok(serde_json::json!({"status":"ok","data":{"node_id":self.endpoint.did()}})),
            "gossip_join" => admit_joined_topic(&mut s, topic).await,
            "gossip_leave" => {
                if !s.joined.remove(topic) {
                    return Ok(gossip_cursor_error("not_joined", "not joined"));
                }
                s.buffers.lock().await.remove(topic);
                s.cursors.lock().await.retain(|(t, _), _| t != topic);
                s.membership();
                s.refresh_peers().await;
                Ok(serde_json::json!({"status":"ok","data":{"topic":topic}}))
            }
            "gossip_send" => {
                if !s.joined.contains(topic) {
                    return Ok(gossip_cursor_error("not_joined", "not joined"));
                }
                let did = self.endpoint.did();
                let buffers = s.buffers.clone();
                gossip_send(request, Some(&did), &buffers, |topic, msg, _| async move {
                    let count = s.broadcast(&topic, &msg);
                    (count, count > 0)
                })
                .await
            }
            _ => {
                topic_store::read_topic(
                    topic_store::TopicStore {
                        joined_topics: &s.joined,
                        buffers: &s.buffers,
                        cursors: &s.cursors,
                        peers: &s.peers,
                        topic_peers: &s.topic_peers,
                    },
                    op,
                    request,
                )
                .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_frames_reject_unknown_fields_and_allow_worst_case_inline_message() {
        for payload in [
            r#"{"type":"hello","v":1,"topics":[],"extra":1}"#,
            r#"{"type":"hello","v":2,"topics":[]}"#,
            r#"{"type":"hello","v":1,"topics":[" space"]}"#,
            r#"{"type":"hello","v":1,"topics":["line\n"]}"#,
        ] {
            assert!(parse(payload.as_bytes(), true).is_err());
        }
        for payload in [
            r#"{"type":"topics","topics":[],"extra":1}"#,
            r#"{"type":"msg","topic":"t","body":{},"extra":1}"#,
            r#"{"type":"hello","v":1,"topics":[]}"#,
        ] {
            assert!(parse(payload.as_bytes(), false).is_err());
        }
        let topic = "\"\\".repeat(128);
        validate_canonical_gossip_topic(&topic).unwrap();
        let mut msg = GossipMessage {
            sender_id: String::new(),
            sender_nick: String::new(),
            content: String::new(),
            ts: 1,
            nonce: 1,
            signature: None,
            sender_session_id: None,
            signed_author: None,
        };
        let overhead = serde_json::to_vec(&msg).unwrap().len();
        msg.content = "x".repeat(GOSSIP_WIRE_MESSAGE_MAX_BYTES - overhead);
        assert_eq!(
            serialize_gossip_wire_message(&msg).unwrap().len(),
            GOSSIP_WIRE_MESSAGE_MAX_BYTES
        );
        let wire = frame_bytes(FrameOut::Msg {
            topic: &topic,
            body: &msg,
        })
        .unwrap();
        assert!(wire.len() <= MESSAGE_MAX + 4);
        let Frame::Msg(received, body) = parse(&wire[4..], false).unwrap() else {
            panic!("message frame");
        };
        assert_eq!(received, topic);
        assert_eq!(
            serde_json::from_value::<GossipMessage>(body)
                .unwrap()
                .content,
            msg.content
        );
        msg.content.push('x');
        assert!(serialize_gossip_wire_message(&msg).is_err());
        let topics: HashSet<_> = (0..100)
            .map(|i| format!("{}{:03}", "\"\\".repeat(126), i))
            .collect();
        assert!(topics
            .iter()
            .all(|t| validate_canonical_gossip_topic(t).is_ok()));
        let hello = frame_bytes(FrameOut::Hello {
            v: 1,
            topics: &topics,
        })
        .unwrap();
        assert!(hello.len() <= CONTROL_MAX + 4);
        assert!(parse(&hello[4..], true).is_ok());
    }
    #[tokio::test]
    async fn frame_length_is_checked_before_payload_read() {
        let (mut sender, mut receiver) = tokio::io::duplex(8);
        sender
            .write_all(&((CONTROL_MAX + 1) as u32).to_be_bytes())
            .await
            .unwrap();
        let error = read_frame(&mut receiver, true).await.unwrap_err();
        assert!(error.to_string().contains("allocation bound"));
    }
    #[tokio::test]
    async fn topic_queue_is_nonblocking_and_fixed_at_thirty_two_frames() {
        let (tx, mut rx) = mpsc::channel::<Arc<[u8]>>(QUEUE_FRAMES);
        let frame: Arc<[u8]> = vec![0; MESSAGE_MAX + 4].into();
        for _ in 0..QUEUE_FRAMES {
            tx.try_send(frame.clone()).unwrap();
        }
        assert!(matches!(
            tx.try_send(frame.clone()),
            Err(mpsc::error::TrySendError::Full(_))
        ));
        assert_eq!(tx.capacity(), 0);
        assert_eq!(rx.len(), 32);
        assert_eq!(Arc::strong_count(&frame), 33);
        drop(tx);
        while rx.recv().await.is_some() {}
        assert_eq!(Arc::strong_count(&frame), 1);
    }
    fn standby(
        conn: ConnectionId,
        tx: mpsc::Sender<Arc<[u8]>>,
        remote: HashSet<String>,
    ) -> Session {
        let (cancel, _) = watch::channel(false);
        let (lifecycle, _) = mpsc::unbounded_channel();
        Session {
            conn,
            outbound: false,
            remote,
            tx,
            cancel,
            changed: Arc::new(Notify::new()),
            idle: Some(Instant::now() + CARRIER_PEER_LINE_WAIT),
            active: false,
            activity: Arc::new(Activity::default()),
            productive: Arc::new(AtomicBool::new(false)),
            lifecycle,
            id: 1,
            guard: None,
        }
    }
    #[test]
    fn promotion_refreshes_membership_before_message_and_recovers_from_full_queue() {
        let mut seed = [33; 32];
        let peer = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id();
        let old = ConnectionId::new_unchecked(1);
        let new = ConnectionId::new_unchecked(2);
        let mut state = State::new(peer);
        state.joined.insert("t2".into());
        let (tx, mut rx) = mpsc::channel(QUEUE_FRAMES);
        tx.try_send(
            frame_bytes(FrameOut::Hello {
                v: 1,
                topics: &HashSet::from(["t1".into()]),
            })
            .unwrap(),
        )
        .unwrap();
        state
            .sessions
            .insert((peer, 2), standby(new, tx, HashSet::from(["t2".into()])));
        state.membership();
        assert_eq!(
            rx.len(),
            1,
            "standby writes only its bounded hello before promotion"
        );
        state.promote(peer, new);
        let message = GossipMessage {
            sender_id: String::new(),
            sender_nick: String::new(),
            content: "body".into(),
            ts: 1,
            nonce: 1,
            signature: None,
            sender_session_id: None,
            signed_author: None,
        };
        assert_eq!(state.broadcast("t2", &message), 1);
        assert!(matches!(
            parse(&rx.try_recv().unwrap()[4..], true).unwrap(),
            Frame::Hello(_)
        ));
        let Frame::Topics(topics) = parse(&rx.try_recv().unwrap()[4..], false).unwrap() else {
            panic!("promotion refresh");
        };
        assert_eq!(topics, HashSet::from(["t2".into()]));
        assert!(
            matches!(parse(&rx.try_recv().unwrap()[4..],false).unwrap(),Frame::Msg(topic,_) if topic=="t2")
        );
        state.clear();
        let (tx, _rx) = mpsc::channel(QUEUE_FRAMES);
        for _ in 0..QUEUE_FRAMES {
            tx.try_send(Arc::from([0u8])).unwrap();
        }
        let (old_tx, _old_rx) = mpsc::channel(QUEUE_FRAMES);
        state.sessions.insert(
            (peer, 1),
            standby(old, old_tx, HashSet::from(["t2".into()])),
        );
        state.selected.insert(peer, 1);
        state
            .sessions
            .insert((peer, 2), standby(new, tx, HashSet::from(["t2".into()])));
        state.promote(peer, new);
        assert!(!state.selected.contains_key(&peer));
        assert!(state.sessions.is_empty());
        assert!(state.begin_open(peer).is_some());
    }
    #[test]
    fn promotion_drops_unselected_sessions_on_the_chosen_connection() {
        let mut seed = [37; 32];
        let peer = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id();
        let conn = ConnectionId::new_unchecked(7);
        let other = ConnectionId::new_unchecked(8);
        let mut state = State::new(peer);
        state.joined.insert("t2".into());
        state.register_connection(peer, conn, Role::StandbyCandidate);
        let mut open = Vec::new();
        for generation in 1..=3 {
            let (tx, rx) = mpsc::channel(QUEUE_FRAMES);
            open.push(rx);
            state.sessions.insert(
                (peer, generation),
                standby(conn, tx, HashSet::from(["t2".into()])),
            );
        }
        let (tx, rx) = mpsc::channel(QUEUE_FRAMES);
        open.push(rx);
        state
            .sessions
            .insert((peer, 4), standby(other, tx, HashSet::from(["t2".into()])));
        state.promote(peer, conn);
        drop(open);
        assert_eq!(state.sessions.len(), 1);
        assert!(state.sessions.contains_key(&(peer, 3)));
        assert_eq!(state.selected.get(&peer), Some(&3));
        assert!(state.sessions.values().all(|session| session.conn == conn));
    }
    #[test]
    fn stale_topic_cleanup_preserves_the_current_outbound_open_token() {
        let mut seed = [34; 32];
        let peer = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id();
        let mut state = State::new(peer);
        state.joined.insert("t".into());
        let first = state.begin_open(peer).unwrap();
        assert!(state.begin_open(peer).is_none());
        state.open_failed(peer, first + 1);
        assert!(state.begin_open(peer).is_none());
        state.open_failed(peer, first);
        let second = state.begin_open(peer).unwrap();
        assert!(second > first);
        state.open_failed(peer, first);
        assert_eq!(state.opening.get(&peer), Some(&second));
        assert!(state.begin_open(peer).is_none());
        let old = ConnectionId::new_unchecked(1);
        let new = ConnectionId::new_unchecked(2);
        state.register_connection(peer, old, Role::Primary);
        state.register_connection(peer, new, Role::StandbyCandidate);
        let (cancel, cancelled) = watch::channel(false);
        state.pending.insert((peer, second), (old, cancel));
        state.promote(peer, new);
        assert!(*cancelled.borrow());
        assert!(state.pending.is_empty());
        assert!(!state.topic_connection_live(old));
        assert!(state.topic_connection_live(new));
        state.remove_connection(new);
        assert!(!state.topic_connection_live(new));
    }

    async fn finish_disjoint_stream(starts_shared: bool) -> (State, Vec<Lifecycle>) {
        let mut seed = [39; 32];
        let peer = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id();
        let conn = ConnectionId::new_unchecked(39);
        let state = Arc::new(Mutex::new(State::new(peer)));
        let opening = {
            let mut s = state.lock().await;
            s.joined.insert("local".into());
            s.membership();
            s.promote(peer, conn);
            s.begin_open(peer).unwrap()
        };
        let (local_io, mut remote_io) = tokio::io::duplex(4096);
        let remote = HashSet::from([if starts_shared { "local" } else { "remote" }.into()]);
        remote_io
            .write_all(
                &frame_bytes(FrameOut::Hello {
                    v: 1,
                    topics: &remote,
                })
                .unwrap(),
            )
            .await
            .unwrap();
        if starts_shared {
            remote_io
                .write_all(
                    &frame_bytes(FrameOut::Topics {
                        topics: &HashSet::from(["remote".into()]),
                    })
                    .unwrap(),
                )
                .await
                .unwrap();
        }
        let (lifecycle, mut events) = mpsc::unbounded_channel();
        let parsed = Arc::new(AtomicBool::new(false));
        tokio::time::timeout(
            CARRIER_PEER_LINE_WAIT * 2,
            run_io(
                state.clone(),
                RunMeta {
                    peer,
                    conn,
                    id: 39,
                    parsed: parsed.clone(),
                    activity: Arc::new(Activity::default()),
                    productive: Arc::new(AtomicBool::new(false)),
                    outbound: true,
                    opening: Some(opening),
                },
                local_io,
                lifecycle,
            ),
        )
        .await
        .expect("the unshared topic stream closes on its idle deadline");
        assert!(parsed.load(Ordering::Acquire));
        let mut observed = Vec::new();
        while let Ok(event) = events.try_recv() {
            observed.push(event);
        }
        let state = Arc::try_unwrap(state).ok().unwrap().into_inner();
        (state, observed)
    }
    #[tokio::test(start_paused = true)]
    async fn disjoint_topic_deadline_keeps_primary_valid() {
        for starts_shared in [false, true] {
            let (state, events) = finish_disjoint_stream(starts_shared).await;
            assert!(
                events
                    .iter()
                    .all(|event| !matches!(event, Lifecycle::Invalid(_))),
                "disjoint topics keep the primary valid"
            );
            assert!(state.sessions.is_empty());
            assert!(state.pending.is_empty());
            assert!(state.topic_connection_live(ConnectionId::new_unchecked(39)));
        }
    }
    #[tokio::test(start_paused = true)]
    async fn disjoint_topic_probe_retries_only_after_local_membership_changes() {
        for starts_shared in [false, true] {
            let (mut s, _) = finish_disjoint_stream(starts_shared).await;
            let peer = s.local.unwrap();
            for _ in 0..8 {
                assert!(
                    s.begin_open(peer).is_none(),
                    "maintenance must stop probing disjoint peers"
                );
            }
            s.joined.insert("remote".into());
            s.membership();
            assert!(
                s.begin_open(peer).is_some(),
                "new local membership permits a fresh probe"
            );
        }
    }
    #[tokio::test]
    async fn losing_or_peer_closed_topic_stream_does_not_invalidate_connection() {
        let mut local_seed = [35; 32];
        let mut remote_seed = [36; 32];
        let mut a = libp2p::identity::Keypair::ed25519_from_bytes(&mut local_seed)
            .unwrap()
            .public()
            .to_peer_id();
        let mut b = libp2p::identity::Keypair::ed25519_from_bytes(&mut remote_seed)
            .unwrap()
            .public()
            .to_peer_id();
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        let conn = ConnectionId::new_unchecked(1);
        let state = Arc::new(Mutex::new(State::new(a)));
        {
            let mut s = state.lock().await;
            s.joined.insert("t".into());
            s.register_connection(b, conn, Role::Primary);
            s.promote(b, conn);
            let (tx, _rx) = mpsc::channel(QUEUE_FRAMES);
            let mut winner = standby(conn, tx, HashSet::from(["t".into()]));
            winner.outbound = false;
            winner.active = true;
            s.sessions.insert((b, 1), winner);
            s.selected.insert(b, 1);
            s.next_generation = 1;
        }
        let (lifecycle_tx, mut lifecycle_rx) = mpsc::unbounded_channel();
        let (local_io, mut remote_io) = tokio::io::duplex(4096);
        let hello = frame_bytes(FrameOut::Hello {
            v: 1,
            topics: &HashSet::from(["t".into()]),
        })
        .unwrap();
        remote_io.write_all(&hello).await.unwrap();
        remote_io.shutdown().await.unwrap();
        run_io(
            state.clone(),
            RunMeta {
                peer: b,
                conn,
                id: 2,
                parsed: Arc::new(AtomicBool::new(false)),
                activity: Arc::new(Activity::default()),
                productive: Arc::new(AtomicBool::new(false)),
                outbound: true,
                opening: None,
            },
            local_io,
            lifecycle_tx.clone(),
        )
        .await;
        while let Ok(event) = lifecycle_rx.try_recv() {
            assert!(!matches!(event, Lifecycle::Invalid(_)));
        }

        let (local_io, remote_io) = tokio::io::duplex(4096);
        drop(remote_io);
        run_io(
            state.clone(),
            RunMeta {
                peer: b,
                conn,
                id: 3,
                parsed: Arc::new(AtomicBool::new(false)),
                activity: Arc::new(Activity::default()),
                productive: Arc::new(AtomicBool::new(false)),
                outbound: true,
                opening: None,
            },
            local_io,
            lifecycle_tx.clone(),
        )
        .await;
        while let Ok(event) = lifecycle_rx.try_recv() {
            assert!(!matches!(event, Lifecycle::Invalid(_)));
        }

        let (local_io, mut remote_io) = tokio::io::duplex(4096);
        let bad = br#"{"type":"hello","v":2,"topics":[]}"#;
        remote_io
            .write_all(&(bad.len() as u32).to_be_bytes())
            .await
            .unwrap();
        remote_io.write_all(bad).await.unwrap();
        remote_io.shutdown().await.unwrap();
        run_io(
            state,
            RunMeta {
                peer: b,
                conn,
                id: 4,
                parsed: Arc::new(AtomicBool::new(false)),
                activity: Arc::new(Activity::default()),
                productive: Arc::new(AtomicBool::new(false)),
                outbound: false,
                opening: None,
            },
            local_io,
            lifecycle_tx,
        )
        .await;
        let mut saw_invalid = false;
        while let Ok(event) = lifecycle_rx.try_recv() {
            if matches!(event, Lifecycle::Invalid(id) if id == conn) {
                saw_invalid = true;
            }
        }
        assert!(saw_invalid);
    }
}
