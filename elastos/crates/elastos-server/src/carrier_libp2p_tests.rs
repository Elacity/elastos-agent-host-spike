use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn identity_seed_roundtrip_and_noncanonical_peer_rejection() {
    let mut seed = [42; 32];
    let signing = ed25519_dalek::SigningKey::from_bytes(&seed);
    let pair = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed).unwrap();
    assert_eq!(seed, [0; 32]);
    let key = Libp2pPeerKey::from_peer_id(pair.public().to_peer_id()).unwrap();
    assert_eq!(key.did(), encode_did_key(&signing.verifying_key()).unwrap());
    assert_eq!(Libp2pPeerKey::from_did(&key.did()).unwrap(), key);
    assert_eq!(key.ed25519, signing.verifying_key().to_bytes());
    let hashed = PeerId::from_bytes(&[vec![0x12, 0x20], vec![7; 32]].concat()).unwrap();
    assert!(Libp2pPeerKey::from_peer_id(hashed).is_err());
    let small = libp2p::identity::ed25519::PublicKey::try_from_bytes(&[0; 32]).unwrap();
    assert!(Libp2pPeerKey::from_peer_id(PeerId::from_public_key(&small.into())).is_err());
}
#[test]
fn pinned_address_and_ticket_bounds() {
    let mut seed = [3; 32];
    let pair = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed).unwrap();
    let key = Libp2pPeerKey::from_peer_id(pair.public().to_peer_id()).unwrap();
    for a in [
        "/ip4/0.0.0.0/tcp/1",
        "/ip6/::/tcp/1",
        "/ip4/127.0.0.1/tcp/0",
        "/dns/localhost/tcp/1",
        "/ip4/127.0.0.1/udp/1",
        "/ip4/127.0.0.1/tcp/1/ws",
    ] {
        assert!(
            !identity::valid_addr(&a.parse().unwrap(), key.peer_id),
            "{a}"
        );
    }
    let address = Libp2pPeerAddr {
        key,
        addrs: vec!["/ip4/127.0.0.1/tcp/12345".parse().unwrap()],
    };
    let ticket = identity::encode_ticket(&address).unwrap();
    assert_eq!(identity::decode_ticket(&ticket), vec![address.clone()]);
    assert_eq!(
        identity::decode_ticket(&ticket.to_lowercase()),
        vec![address]
    );
    assert!(identity::decode_ticket(&"A".repeat(8193)).is_empty());
    assert!(identity::decode_ticket("malformed").is_empty());
}
#[test]
fn productive_counter_guard_and_slot_lifetime() {
    let activity = Arc::new(Activity::default());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let slots = Arc::new(tokio::sync::Semaphore::new(4));
    let conn = ConnectionId::new_unchecked(1);
    let guard = StreamLifecycleGuard {
        conn,
        id: 2,
        activity: activity.clone(),
        productive: Arc::new(AtomicBool::new(false)),
        tx,
        _permit: Some(slots.clone().try_acquire_owned().unwrap()),
    };
    guard.mark_productive();
    guard.mark_productive();
    assert_eq!(activity.count.load(Ordering::Acquire), 1);
    drop(guard);
    assert_eq!(activity.count.load(Ordering::Acquire), 0);
    assert_eq!(slots.available_permits(), 4);
    assert!(matches!(rx.try_recv().unwrap(),Lifecycle::Productive(c,2) if c==conn));
    assert!(matches!(rx.try_recv().unwrap(),Lifecycle::Unproductive(c,2) if c==conn));
    assert!(matches!(rx.try_recv().unwrap(),Lifecycle::Closed(c,2) if c==conn));
    assert!(rx.try_recv().is_err());
    let mut table = HashMap::new();
    let mut seed = [8; 32];
    let peer = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
        .unwrap()
        .public()
        .to_peer_id();
    table.insert(peer, handler::PeerSlots::default());
    let active = table[&peer].inbound.clone().try_acquire_owned().unwrap();
    handler::prune(&mut table);
    assert!(table.contains_key(&peer));
    drop(active);
    handler::prune(&mut table);
    assert!(table.is_empty());
}
struct CountProvider(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl Provider for CountProvider {
    async fn handle(
        &self,
        _: ResourceRequest,
    ) -> std::result::Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("typed calls only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec![]
    }
    fn name(&self) -> &'static str {
        "carrier-proof"
    }
    async fn send_raw(
        &self,
        _: &serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(serde_json::json!({"status":"ok"}))
    }
}
fn invocation(target: &str) -> ProviderInvocation {
    ProviderInvocation {
        source: "carrier-proof".into(),
        target: target.into(),
        op: "deliver".into(),
        request: serde_json::Value::Null,
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: ProviderInvocationTransport::Local,
    }
}
fn deliver_request(target: &str, body: &str) -> serde_json::Value {
    serde_json::json!({
        "op": "deliver",
        "body": body,
        "_runtime_invocation": {
            "schema": "elastos.provider.invocation/v1",
            "source": "carrier-proof",
            "target": target,
            "op": "deliver",
            "capability": format!("provider:carrier-proof->{target}:deliver"),
            "transport": "carrier-provider-plane",
            "carrier": null,
            "transfer": "json",
            "range": null,
            "progress": null,
        }
    })
}
async fn attempt(
    invoker: &Libp2pCarrierProviderInvoker,
    addr: Libp2pPeerAddr,
    target: &str,
) -> Result<serde_json::Value> {
    let client = peer_route::Route(invoker)
        .connected_client(&invoker.endpoint, addr, 2)
        .await?;
    let opened = std::sync::atomic::AtomicBool::new(false);
    peer_wire::exchange::<Libp2pCarrierProviderInvoker>(
        &client,
        &invocation(target),
        deliver_request(target, "cHJvb2Y="),
        &opened,
    )
    .await
}
async fn fixture(
    seed: u8,
    dir: &Path,
    registry: &Arc<ProviderRegistry>,
    server: bool,
) -> Result<Libp2pNode> {
    start_libp2p_carrier_node([seed; 32], dir.into(), Arc::downgrade(registry), server).await
}

fn remembered_peer(seed: u8) -> Libp2pPeerAddr {
    let mut bytes = [seed; 32];
    let key = Libp2pPeerKey::from_peer_id(
        libp2p::identity::Keypair::ed25519_from_bytes(&mut bytes)
            .unwrap()
            .public()
            .to_peer_id(),
    )
    .unwrap();
    Libp2pPeerAddr {
        key,
        addrs: vec![format!(
            "/ip4/127.0.0.1/tcp/{}/p2p/{}",
            20_000 + u16::from(seed),
            key.peer_id
        )
        .parse()
        .unwrap()],
    }
}

#[test]
fn address_book_evicts_the_oldest_entry_past_128() {
    let book = Libp2pAddressBook::default();
    let peers: Vec<_> = (1u8..=129).map(remembered_peer).collect();
    for peer in &peers {
        book.remember_addrs(peer.key, std::slice::from_ref(peer));
    }
    {
        let stored = book.0.lock().expect("Carrier address book");
        assert_eq!(stored.by_peer.len(), ADDRESS_BOOK_CAP);
        assert!(!stored.by_peer.contains_key(&peers[0].key));
        assert!(stored.by_peer.contains_key(&peers[1].key));
        assert!(stored.by_peer.contains_key(&peers[128].key));
    }
    book.remember_addrs(peers[1].key, std::slice::from_ref(&peers[1]));
    let extra = remembered_peer(131);
    book.remember_addrs(extra.key, std::slice::from_ref(&extra));
    let stored = book.0.lock().expect("Carrier address book");
    assert_eq!(stored.by_peer.len(), ADDRESS_BOOK_CAP);
    assert!(stored.by_peer.contains_key(&peers[1].key));
    assert!(!stored.by_peer.contains_key(&peers[2].key));
    assert!(stored.by_peer.contains_key(&extra.key));
}

#[tokio::test]
async fn mapped_address_impostor_falsifier_with_cached_rendezvous_and_terminal_barriers() {
    let dirs = [
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    ];
    let registries: Vec<_> = (0..4).map(|_| Arc::new(ProviderRegistry::new())).collect();
    let mut nodes = Vec::new();
    let result: Result<()> = async {
        for (index, dir) in dirs.iter().enumerate() {
            nodes
                .push(fixture(index as u8 + 20, dir.path(), &registries[index], index == 3).await?);
        }
        let (a, b, t, r) = (&nodes[0], &nodes[1], &nodes[2], &nodes[3]);
        let b_calls = Arc::new(AtomicUsize::new(0));
        let t_calls = Arc::new(AtomicUsize::new(0));
        registries[1]
            .register_sub_provider(
                "collaboration-direct",
                Arc::new(CountProvider(b_calls.clone())),
            )
            .await?;
        registries[2]
            .register_sub_provider(
                "collaboration-direct",
                Arc::new(CountProvider(t_calls.clone())),
            )
            .await?;
        t.endpoint.dial(r.address.clone(), 2).await?;
        a.endpoint.dial(r.address.clone(), 2).await?;
        t.endpoint.register("carrier-proof", r.address.key).await?;
        let discovered = a
            .endpoint
            .discover(&t.endpoint.did(), "carrier-proof", r.address.key, 2)
            .await?;
        anyhow::ensure!(
            discovered.addrs.contains(&t.address.addrs[0]),
            "rendezvous target missing"
        );
        let (reply, result) = oneshot::channel();
        a.endpoint
            .commands
            .send(Command::Cached {
                key: t.address.key,
                reply,
            })
            .map_err(|_| transport_error())?;
        let cached = result.await?;
        anyhow::ensure!(
            cached.contains(&t.address.addrs[0]),
            "rendezvous callback lacks target address"
        );
        let invoker =
            Libp2pCarrierProviderInvoker::new(a.endpoint.clone(), Arc::downgrade(&registries[0]));
        for target in ["collaboration-direct", DID_MESSAGE_TARGET] {
            let before_b = b.endpoint.observations.snapshot().len();
            let before_t = t.endpoint.observations.snapshot().len();
            let before_t_calls = t_calls.load(Ordering::SeqCst);
            let before_t_inbox = t.endpoint.did_message_inbox().await.lock().unwrap().len();
            let before_a = a.endpoint.observations.snapshot().len();
            let wrong = Libp2pPeerAddr {
                key: t.address.key,
                addrs: b.address.addrs.clone(),
            };
            let answer = attempt(&invoker, wrong, target).await;
            let _ = peer_route::Route(&invoker).forget_peer(t.address.key).await;
            // The owner terminal barrier is after client completion. A Noise
            // rejection has no Carrier handler to join. Established attempts
            // also wait for every started handler's JoinSet completion; shutdown
            // joins supervisors on every other exit, including unexpected success.
            b.endpoint
                .observations
                .wait(|events| observe::attempt_complete(&events[before_b..]))
                .await?;
            anyhow::ensure!(answer.is_err(), "impostor accepted the target's call");
            anyhow::ensure!(
                b_calls.load(Ordering::SeqCst) == 0,
                "impostor dispatched provider call"
            );
            anyhow::ensure!(
                b.endpoint
                    .did_message_inbox()
                    .await
                    .lock()
                    .unwrap()
                    .is_empty(),
                "impostor received DID message"
            );
            anyhow::ensure!(
                t.endpoint.observations.snapshot()[before_t..]
                    .iter()
                    .filter_map(|e| match e {
                        observe::Event::Established(peer, id) => Some((Some(*peer), *id)),
                        observe::Event::Incoming(id) => Some((None, *id)),
                        _ => None,
                    })
                    .next()
                    .is_none(),
                "pinned dial escaped to reachable target"
            );
            anyhow::ensure!(
                t_calls.load(Ordering::SeqCst) == before_t_calls
                    && t.endpoint.did_message_inbox().await.lock().unwrap().len() == before_t_inbox,
                "target dispatched during pinned failure"
            );
            let dialed: Vec<_> = a.endpoint.observations.snapshot()[before_a..]
                .iter()
                .filter_map(|e| {
                    if let observe::Event::Dial(addr) = e {
                        Some(addr.clone())
                    } else {
                        None
                    }
                })
                .collect();
            let expected = b.address.addrs[0]
                .clone()
                .with(libp2p::multiaddr::Protocol::P2p(t.address.key.peer_id));
            anyhow::ensure!(
                !dialed.is_empty() && dialed.iter().all(|addr| addr == &expected),
                "explicit dial identity or address snapshot changed"
            );
            let restored = attempt(&invoker, t.address.clone(), target).await?;
            anyhow::ensure!(restored["status"] == "ok", "restored call failed");
            let cached = invoker
                .clients
                .lock()
                .await
                .get(&t.address.key)
                .cloned()
                .context("restored cache")?;
            Libp2pCarrierProviderInvoker::transport_failed(&cached).await?;
            a.endpoint
                .observations
                .wait(|events| {
                    events
                        .iter()
                        .any(|e| matches!(e,observe::Event::Terminal(id) if *id==cached.conn))
                })
                .await?;
            peer_route::Route(&invoker).forget_peer(t.address.key).await;
        }
        anyhow::ensure!(
            t_calls.load(Ordering::SeqCst) == 1,
            "restored provider count"
        );
        anyhow::ensure!(
            t.endpoint.did_message_inbox().await.lock().unwrap().len() == 1,
            "restored DID inbox count"
        );
        // A bound, non-listening socket reserves the refused port.
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.bind("127.0.0.1:0".parse()?)?;
        let port = socket.local_addr()?.port();
        anyhow::ensure!(
            tokio::net::TcpStream::connect(socket.local_addr()?)
                .await
                .is_err(),
            "closed-port fixture is listening"
        );
        let wrong = Libp2pPeerAddr {
            key: t.address.key,
            addrs: vec![format!("/ip4/127.0.0.1/tcp/{port}").parse()?],
        };
        anyhow::ensure!(
            attempt(&invoker, wrong.clone(), DID_MESSAGE_TARGET)
                .await
                .is_err(),
            "closed-port pin escaped through rendezvous"
        );
        // The route's separate, pre-dispatch fallback removes ticket locations
        // and resolves the plain key from the validated rendezvous snapshot.
        let ticket = identity::encode_ticket(&wrong)?;
        peer_route::Route(&invoker)
            .remember_ticket_route(&t.endpoint.did(), &ticket)
            .await?;
        let delivered = peer_route::Route(&invoker)
            .invoke_peer_did(
                &t.endpoint.did(),
                &Some(2000),
                2,
                &invocation(DID_MESSAGE_TARGET),
                deliver_request(DID_MESSAGE_TARGET, "ZmFsbGJhY2s="),
            )
            .await?;
        anyhow::ensure!(
            delivered["status"] == "ok",
            "plain-key route fallback failed"
        );
        anyhow::ensure!(
            t.endpoint.did_message_inbox().await.lock().unwrap().len() == 2,
            "fallback delivery count"
        );
        Ok(())
    }
    .await;
    for node in nodes {
        node.shutdown().await;
    }
    result.unwrap();
}

#[tokio::test]
async fn rendezvous_default_ttl_interval_is_inclusive() {
    let r_dir = tempfile::tempdir().unwrap();
    let client_dirs = [
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    ];
    let registry = Arc::new(ProviderRegistry::new());
    let mut nodes = Vec::new();
    let result: Result<()> = async {
        nodes.push(fixture(90, r_dir.path(), &registry, true).await?);
        let r_addr = nodes[0].address.clone();
        let cases = [(7199, false), (7200, true), (259200, true), (259201, false)];
        for (index, (ttl, accepted)) in cases.into_iter().enumerate() {
            let client = fixture(
                91 + index as u8,
                client_dirs[index].path(),
                &registry,
                false,
            )
            .await?;
            let endpoint = client.endpoint.clone();
            nodes.push(client);
            endpoint.dial(r_addr.clone(), 2).await?;
            let (reply, result) = oneshot::channel();
            endpoint
                .commands
                .send(Command::Register {
                    ttl,
                    namespace: libp2p::rendezvous::Namespace::new("ttl-proof".into())?,
                    server: r_addr.key.peer_id,
                    reply,
                })
                .map_err(|_| transport_error())?;
            let outcome = tokio::time::timeout(Duration::from_secs(2), result).await??;
            anyhow::ensure!(
                outcome.is_ok() == accepted,
                "unexpected rendezvous TTL result for {ttl}: {outcome:?}"
            );
        }
        Ok(())
    }
    .await;
    for node in nodes {
        node.shutdown().await;
    }
    result.unwrap();
}

#[test]
fn upstream_limiter_pending_slots_recover_on_terminal_events() {
    use libp2p::swarm::{
        behaviour::{DialFailure, ListenFailure},
        DialError, FromSwarm, ListenError, NetworkBehaviour,
    };
    let mut limits = admission_limits();
    let addr: Multiaddr = "/ip4/127.0.0.1/tcp/1".parse().unwrap();
    for id in 1..=8 {
        limits
            .handle_pending_inbound_connection(ConnectionId::new_unchecked(id), &addr, &addr)
            .unwrap();
    }
    assert!(limits
        .handle_pending_inbound_connection(ConnectionId::new_unchecked(9), &addr, &addr)
        .is_err());
    for id in 1..=8 {
        limits.on_swarm_event(FromSwarm::ListenFailure(ListenFailure {
            local_addr: &addr,
            send_back_addr: &addr,
            error: &ListenError::Aborted,
            connection_id: ConnectionId::new_unchecked(id),
            peer_id: None,
        }));
    }
    limits
        .handle_pending_inbound_connection(ConnectionId::new_unchecked(10), &addr, &addr)
        .unwrap();
    for id in 11..=18 {
        limits
            .handle_pending_outbound_connection(
                ConnectionId::new_unchecked(id),
                None,
                std::slice::from_ref(&addr),
                libp2p::core::Endpoint::Dialer,
            )
            .unwrap();
    }
    assert!(limits
        .handle_pending_outbound_connection(
            ConnectionId::new_unchecked(19),
            None,
            std::slice::from_ref(&addr),
            libp2p::core::Endpoint::Dialer
        )
        .is_err());
    for id in 11..=18 {
        limits.on_swarm_event(FromSwarm::DialFailure(DialFailure {
            peer_id: None,
            error: &DialError::NoAddresses,
            connection_id: ConnectionId::new_unchecked(id),
        }));
    }
    limits
        .handle_pending_outbound_connection(
            ConnectionId::new_unchecked(20),
            None,
            &[addr],
            libp2p::core::Endpoint::Dialer,
        )
        .unwrap();
}

// This unit fixture exercises the real owner command table without a listener.
// The TCP timing and held-I/O acceptance cases remain separate transport tests.
fn owner_table_fixture() -> Owner {
    use libp2p::core::{muxing::StreamMuxerBox, transport::dummy::DummyTransport};
    let mut seed = [119; 32];
    let pair = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed).unwrap();
    let key = Libp2pPeerKey::from_peer_id(pair.public().to_peer_id()).unwrap();
    let slots = SlotMap::default();
    let behaviour = Behaviour {
        limits: admission_limits(),
        carrier: CarrierBehaviour::new(slots.clone()),
        ping: ping::BoundedPing::new(),
        rendezvous: libp2p::rendezvous::client::Behaviour::new(pair),
        server: None.into(),
    };
    let swarm = Swarm::new(
        DummyTransport::<(PeerId, StreamMuxerBox)>::new().boxed(),
        behaviour,
        key.peer_id,
        libp2p::swarm::Config::with_tokio_executor(),
    );
    let (commands, _) = mpsc::unbounded_channel();
    let (lifecycle_tx, lifecycle) = mpsc::unbounded_channel();
    let endpoint = Libp2pEndpoint {
        key,
        commands,
        slots,
        book: Libp2pAddressBook::default(),
        state: Arc::new(Mutex::new(topic::State::new(key.peer_id))),
        observations: Arc::default(),
    };
    Owner {
        swarm,
        endpoint,
        connections: HashMap::new(),
        dials: HashMap::new(),
        opens: HashMap::new(),
        discovery: None,
        discovered: BTreeMap::new(),
        registrations: HashMap::new(),
        deferred: Vec::new(),
        lifecycle,
        lifecycle_tx,
        next_stream: 1,
        data_dir: PathBuf::new(),
        registry: Weak::new(),
        signing_key: None,
        browser_exit_network: None,
        tasks: tokio::task::JoinSet::new(),
        task_connections: HashMap::new(),
        external: HashSet::new(),
        closed_at: HashMap::new(),
    }
}
fn table_connection(
    key: Libp2pPeerKey,
    dialer: PeerId,
    role: Role,
    live: bool,
    grace: Duration,
) -> Connection {
    let activity = Arc::new(Activity::default());
    activity.count.store(usize::from(live), Ordering::Release);
    Connection {
        key,
        dialer,
        established: Instant::now(),
        last_ping: None,
        role,
        eligible: Arc::new(AtomicBool::new(role == Role::Primary)),
        activity,
        streams: if live {
            HashSet::from([1])
        } else {
            HashSet::new()
        },
        topic_streams: HashSet::new(),
        productive: if live {
            HashSet::from([1])
        } else {
            HashSet::new()
        },
        idle: None,
        retire_at: None,
        grace,
        ping_failures: 0,
    }
}
#[tokio::test(start_paused = true)]
async fn retired_failure_ack_preserves_live_stream_and_original_drain_grace() {
    let mut owner = owner_table_fixture();
    let mut seed = [120; 32];
    let peer = Libp2pPeerKey::from_peer_id(
        libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id(),
    )
    .unwrap();
    let old = ConnectionId::new_unchecked(1);
    let new = ConnectionId::new_unchecked(2);
    owner.connections.insert(
        old,
        table_connection(
            peer,
            peer.peer_id,
            Role::Retired,
            true,
            CROSS_DIAL_RETIRE_GRACE,
        ),
    );
    owner.connections.insert(
        new,
        table_connection(
            peer,
            owner.endpoint.key.peer_id,
            Role::Primary,
            false,
            Duration::ZERO,
        ),
    );
    for _ in 0..2 {
        let (reply, result) = oneshot::channel();
        assert!(
            owner
                .command(Command::Failed {
                    key: peer,
                    conn: old,
                    reply
                })
                .await
        );
        result.await.unwrap().unwrap();
        assert_eq!(owner.connections[&old].role, Role::Retired);
        assert_eq!(owner.connections[&old].streams.len(), 1);
        assert_eq!(owner.connections[&old].productive.len(), 1);
        assert_eq!(
            owner.connections[&old]
                .activity
                .count
                .load(Ordering::Acquire),
            1
        );
        assert!(owner.connections[&new].eligible.load(Ordering::Acquire));
        assert!(!owner
            .endpoint
            .observations
            .snapshot()
            .iter()
            .any(|e| matches!(e,observe::Event::CloseRequested(id) if *id==old)));
    }
    owner.connections[&old]
        .activity
        .count
        .store(0, Ordering::Release);
    owner.lifecycle(Lifecycle::Unproductive(old, 1));
    owner.lifecycle(Lifecycle::Closed(old, 1));
    let deadline = owner.connections[&old].retire_at.unwrap();
    let (reply, result) = oneshot::channel();
    owner
        .command(Command::Failed {
            key: peer,
            conn: old,
            reply,
        })
        .await;
    result.await.unwrap().unwrap();
    assert_eq!(owner.connections[&old].retire_at, Some(deadline));
    tokio::time::advance(CROSS_DIAL_RETIRE_GRACE).await;
    owner.maintain().await;
    assert_eq!(owner.connections[&old].role, Role::Failed);
    assert_eq!(owner.connections[&new].role, Role::Primary);
    assert_eq!(
        owner
            .endpoint
            .observations
            .snapshot()
            .iter()
            .filter(|e| matches!(e,observe::Event::CloseRequested(id) if *id==old))
            .count(),
        1
    );
}
#[tokio::test]
async fn same_direction_drained_retiree_closes_in_the_transition_without_a_tick() {
    let mut owner = owner_table_fixture();
    let mut seed = [121; 32];
    let peer = Libp2pPeerKey::from_peer_id(
        libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id(),
    )
    .unwrap();
    let old = ConnectionId::new_unchecked(1);
    let new = ConnectionId::new_unchecked(2);
    let dialer = owner.endpoint.key.peer_id;
    owner.connections.insert(
        old,
        table_connection(peer, dialer, Role::Primary, false, Duration::ZERO),
    );
    owner.connections.insert(
        new,
        table_connection(peer, dialer, Role::StandbyCandidate, false, Duration::ZERO),
    );
    owner.promote(new).await;
    assert_eq!(owner.connections[&old].role, Role::Failed);
    assert!(owner.connections[&new].eligible.load(Ordering::Acquire));
    assert_eq!(
        owner
            .endpoint
            .observations
            .snapshot()
            .iter()
            .filter(|e| matches!(e,observe::Event::CloseRequested(id) if *id==old))
            .count(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn admission_deadline_includes_owner_delay_and_does_not_renew_on_partial_bytes() {
    use libp2p::futures::{future::poll_fn, io::Cursor};
    let admitted = Instant::now();
    let mut input = Cursor::new(b"ab".as_slice());
    let parsed = AtomicBool::new(false);
    let mut buf = [0; 1];
    let mut deadline = Some(Box::pin(tokio::time::sleep_until(
        admitted + CARRIER_PEER_LINE_WAIT,
    )));
    assert_eq!(
        poll_fn(|cx| poll_admitted_read(&mut input, &parsed, &mut deadline, cx, &mut buf))
            .await
            .unwrap(),
        1
    );
    tokio::time::advance(CARRIER_PEER_LINE_WAIT + Duration::from_millis(1)).await;
    let error = poll_fn(|cx| poll_admitted_read(&mut input, &parsed, &mut deadline, cx, &mut buf))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(input.position(), 1);
    // Creating the timer after delayed owner delivery retains the admission's
    // original absolute deadline, even with bytes already ready to read.
    deadline = Some(Box::pin(tokio::time::sleep_until(
        admitted + CARRIER_PEER_LINE_WAIT,
    )));
    assert!(
        poll_fn(|cx| poll_admitted_read(&mut input, &parsed, &mut deadline, cx, &mut buf))
            .await
            .is_err()
    );
    assert_eq!(input.position(), 1);
    parsed.store(true, Ordering::Release);
    assert_eq!(
        poll_fn(|cx| poll_admitted_read(&mut input, &parsed, &mut deadline, cx, &mut buf))
            .await
            .unwrap(),
        1
    );
    assert_eq!(buf, [b'b']);
}

#[tokio::test(start_paused = true)]
async fn plain_key_resolution_uses_validated_discovery_without_extending_a_pin() {
    let mut owner = owner_table_fixture();
    let mut seed = [122; 32];
    let key = Libp2pPeerKey::from_peer_id(
        libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id(),
    )
    .unwrap();
    let real: Multiaddr = "/ip4/127.0.0.1/tcp/12345".parse().unwrap();
    let pinned = Libp2pPeerAddr {
        key,
        addrs: vec!["/ip4/127.0.0.1/tcp/12346".parse().unwrap()],
    };
    owner.cache_discovery(key, vec![real.clone()], 2);
    owner
        .endpoint
        .book
        .remember_addrs(key, std::slice::from_ref(&pinned));
    assert_eq!(owner.resolve_addr(pinned.clone()).unwrap(), pinned);
    owner.endpoint.book.forget_addrs(key);
    assert_eq!(owner.resolve_addr(key.into()).unwrap().addrs, vec![real]);
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(owner.resolve_addr(key.into()).is_err());
}

#[tokio::test]
async fn impostor_barrier_waits_for_handler_join_after_connection_terminal() {
    let mut owner = owner_table_fixture();
    let conn = ConnectionId::new_unchecked(77);
    let (release, wait) = oneshot::channel();
    owner
        .endpoint
        .observations
        .push(observe::Event::Incoming(conn));
    owner.spawn_task(conn, async move {
        let _ = wait.await;
    });
    owner
        .endpoint
        .observations
        .push(observe::Event::Terminal(conn));
    assert!(!observe::attempt_complete(
        &owner.endpoint.observations.snapshot()
    ));
    release.send(()).unwrap();
    let finished = owner.tasks.join_next_with_id().await;
    assert!(!observe::attempt_complete(
        &owner.endpoint.observations.snapshot()
    ));
    owner.finished_task(finished);
    assert!(observe::attempt_complete(
        &owner.endpoint.observations.snapshot()
    ));
}

fn peer_key(seed: u8) -> Libp2pPeerKey {
    let mut bytes = [seed; 32];
    Libp2pPeerKey::from_peer_id(
        libp2p::identity::Keypair::ed25519_from_bytes(&mut bytes)
            .unwrap()
            .public()
            .to_peer_id(),
    )
    .unwrap()
}

async fn deliver_ping(owner: &mut Owner, peer: PeerId, conn: ConnectionId, ok: bool) {
    let result = if ok {
        Ok(Duration::from_millis(1))
    } else {
        Err(libp2p::ping::Failure::Timeout)
    };
    let mut ready = None;
    owner
        .event(
            libp2p::swarm::SwarmEvent::Behaviour(BehaviourEvent::Ping(libp2p::ping::Event {
                peer,
                connection: conn,
                result,
            })),
            &mut ready,
        )
        .await;
}

#[tokio::test(start_paused = true)]
async fn standby_retirement_waits_for_a_post_establishment_ping() {
    let mut owner = owner_table_fixture();
    let peer = peer_key(130);
    let primary = ConnectionId::new_unchecked(1);
    let standby = ConnectionId::new_unchecked(2);
    owner.connections.insert(
        primary,
        table_connection(
            peer,
            owner.endpoint.key.peer_id,
            Role::Primary,
            false,
            Duration::ZERO,
        ),
    );
    owner.connections.insert(
        standby,
        table_connection(
            peer,
            peer.peer_id,
            Role::StandbyRetire,
            false,
            Duration::ZERO,
        ),
    );
    deliver_ping(&mut owner, peer.peer_id, primary, true).await;
    assert_eq!(owner.connections[&standby].role, Role::StandbyRetire);
    owner.connections.get_mut(&standby).unwrap().last_ping = Some(Instant::now());
    deliver_ping(&mut owner, peer.peer_id, primary, true).await;
    assert_eq!(owner.connections[&standby].role, Role::Retired);
}

#[tokio::test]
async fn hold_alone_does_not_block_ping_eviction() {
    let mut owner = owner_table_fixture();
    let peer = peer_key(131);
    let conn = ConnectionId::new_unchecked(4);
    owner.connections.insert(
        conn,
        table_connection(peer, peer.peer_id, Role::Primary, true, Duration::ZERO),
    );
    owner.connections.get_mut(&conn).unwrap().streams.clear();
    assert!(!owner.connections[&conn].productive.is_empty());
    deliver_ping(&mut owner, peer.peer_id, conn, false).await;
    assert_eq!(owner.connections[&conn].role, Role::Failed);
    assert!(owner
        .endpoint
        .observations
        .snapshot()
        .iter()
        .any(|event| matches!(event, observe::Event::CloseRequested(id) if *id == conn)));
}

#[tokio::test]
async fn consecutive_ping_failures_evict_a_topic_only_connection() {
    let mut owner = owner_table_fixture();
    let peer = peer_key(141);
    let conn = ConnectionId::new_unchecked(6);
    let mut connection = table_connection(peer, peer.peer_id, Role::Primary, true, Duration::ZERO);
    connection.topic_streams.insert(1);
    owner.connections.insert(conn, connection);
    deliver_ping(&mut owner, peer.peer_id, conn, false).await;
    assert_eq!(owner.connections[&conn].role, Role::Primary);
    deliver_ping(&mut owner, peer.peer_id, conn, false).await;
    assert_eq!(owner.connections[&conn].role, Role::Failed);
}

#[tokio::test]
async fn ping_failures_keep_a_connection_that_has_a_request_stream() {
    let mut owner = owner_table_fixture();
    let peer = peer_key(142);
    let conn = ConnectionId::new_unchecked(7);
    owner.connections.insert(
        conn,
        table_connection(peer, peer.peer_id, Role::Primary, true, Duration::ZERO),
    );
    deliver_ping(&mut owner, peer.peer_id, conn, false).await;
    deliver_ping(&mut owner, peer.peer_id, conn, false).await;
    assert_eq!(owner.connections[&conn].role, Role::Primary);
}

#[tokio::test(start_paused = true)]
async fn coalesced_dial_keeps_the_longer_deadline_and_a_distinct_address() {
    let mut owner = owner_table_fixture();
    let peer = peer_key(140);
    let first: Multiaddr = format!("/ip4/127.0.0.1/tcp/4101/p2p/{}", peer.peer_id)
        .parse()
        .unwrap();
    let second: Multiaddr = format!("/ip4/127.0.0.1/tcp/4102/p2p/{}", peer.peer_id)
        .parse()
        .unwrap();
    let short = Instant::now() + Duration::from_secs(2);
    let long = Instant::now() + Duration::from_secs(10);
    let (first_reply, _) = oneshot::channel();
    let (longer_reply, _) = oneshot::channel();
    let (other_reply, _) = oneshot::channel();
    owner.dial(
        Libp2pPeerAddr {
            key: peer,
            addrs: vec![first.clone()],
        },
        short,
        first_reply,
    );
    owner.dial(
        Libp2pPeerAddr {
            key: peer,
            addrs: vec![first],
        },
        long,
        longer_reply,
    );
    assert_eq!(owner.dials.len(), 1);
    let pending = owner.dials.values().next().unwrap();
    assert_eq!(pending.until, long);
    assert_eq!(pending.replies.len(), 2);
    owner.dial(
        Libp2pPeerAddr {
            key: peer,
            addrs: vec![second],
        },
        long,
        other_reply,
    );
    assert_eq!(owner.dials.len(), 2);
    tokio::time::advance(Duration::from_secs(2)).await;
    owner.maintain().await;
    assert_eq!(owner.dials.len(), 2);
    tokio::time::advance(Duration::from_secs(8)).await;
    owner.maintain().await;
    assert!(owner.dials.is_empty());
}

#[tokio::test]
async fn dial_failure_removes_expected_peer() {
    let mut owner = owner_table_fixture();
    let peer = peer_key(132);
    let conn = ConnectionId::new_unchecked(9);
    owner
        .swarm
        .behaviour_mut()
        .carrier
        .expected
        .insert(conn, peer);
    let (reply, result) = oneshot::channel();
    owner.dials.insert(
        conn,
        PendingDial {
            key: peer,
            addrs: Vec::new(),
            until: Instant::now() + Duration::from_secs(1),
            replies: vec![reply],
        },
    );
    owner.dial_failed(conn);
    assert!(
        !owner.swarm.behaviour().carrier.expected.contains_key(&conn),
        "dial failure left the expected peer"
    );
    assert!(owner.dials.is_empty());
    let Err(error) = result.await.expect("dial reply") else {
        panic!("dial failure returned a client");
    };
    assert!(error.downcast_ref::<CarrierTransportFailure>().is_some());
}

#[tokio::test]
async fn discover_failure_is_a_plain_transport_error() {
    let mut owner = owner_table_fixture();
    let (reply, result) = oneshot::channel();
    let server = owner.endpoint.key.peer_id;
    owner.discovery = Some(Discovery {
        key: owner.endpoint.key,
        server,
        namespace: libp2p::rendezvous::Namespace::from_static("carrier-proof"),
        until: Instant::now() + Duration::from_secs(5),
        pages: 0,
        rows: 0,
        reply,
    });
    owner.rendezvous(libp2p::rendezvous::client::Event::DiscoverFailed {
        rendezvous_node: server,
        namespace: None,
        error: libp2p::rendezvous::ErrorCode::Unavailable,
    });
    let error = result.await.expect("discovery reply").unwrap_err();
    assert!(error.downcast_ref::<CarrierTransportFailure>().is_some());
    assert!(owner.discovery.is_none());

    let (reply, result) = oneshot::channel();
    owner.discovery = Some(Discovery {
        key: owner.endpoint.key,
        server,
        namespace: libp2p::rendezvous::Namespace::from_static("carrier-proof"),
        until: Instant::now(),
        pages: 0,
        rows: 0,
        reply,
    });
    owner.maintain().await;
    let error = result.await.expect("expired discovery reply").unwrap_err();
    assert!(error.downcast_ref::<CarrierTransportFailure>().is_some());
}

#[tokio::test(start_paused = true)]
async fn discovered_cache_caps_at_thirty_two_and_expires() {
    let mut owner = owner_table_fixture();
    let mut keys = Vec::new();
    for index in 0..33u8 {
        let key = peer_key(140 + index);
        let addr: Multiaddr = format!("/ip4/127.0.0.1/tcp/{}", 20000 + u16::from(index))
            .parse()
            .unwrap();
        owner.cache_discovery(key, vec![addr], u64::from(index) + 1);
        keys.push(key);
    }
    assert_eq!(owner.discovered.len(), 32);
    assert!(!owner.discovered.contains_key(&keys[0]));
    assert!(owner.discovered.contains_key(&keys[32]));
    tokio::time::advance(Duration::from_secs(34)).await;
    assert!(owner.resolve_addr(keys[32].into()).is_err());
}

struct GateProvider {
    started: Arc<AtomicUsize>,
    release: Arc<std::sync::atomic::AtomicBool>,
}
#[async_trait::async_trait]
impl Provider for GateProvider {
    async fn handle(
        &self,
        _: ResourceRequest,
    ) -> std::result::Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("typed calls only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec![]
    }
    fn name(&self) -> &'static str {
        "carrier-gate"
    }
    async fn send_raw(
        &self,
        _: &serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        while !self.release.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(serde_json::json!({"status":"ok"}))
    }
}

async fn invoke_deliver(
    invoker: &Libp2pCarrierProviderInvoker,
    did: &str,
) -> std::result::Result<serde_json::Value, ProviderError> {
    peer_route::Route(invoker)
        .invoke_peer_did(
            did,
            &None,
            3,
            &invocation("collaboration-direct"),
            deliver_request("collaboration-direct", "eA=="),
        )
        .await
}

#[tokio::test]
async fn eight_concurrent_exchanges_to_one_peer_all_complete() {
    let left_dir = tempfile::tempdir().unwrap();
    let right_dir = tempfile::tempdir().unwrap();
    let left_registry = Arc::new(ProviderRegistry::new());
    let right_registry = Arc::new(ProviderRegistry::new());
    let calls = Arc::new(AtomicUsize::new(0));
    right_registry
        .register_sub_provider(
            "collaboration-direct",
            Arc::new(CountProvider(calls.clone())),
        )
        .await
        .unwrap();
    let left = fixture(160, left_dir.path(), &left_registry, false)
        .await
        .unwrap();
    let right = fixture(161, right_dir.path(), &right_registry, false)
        .await
        .unwrap();
    left.endpoint.remember(right.address.clone());
    let invoker = Arc::new(Libp2pCarrierProviderInvoker::new(
        left.endpoint.clone(),
        Arc::downgrade(&left_registry),
    ));
    let did = right.endpoint.did();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let invoker = Arc::clone(&invoker);
        let did = did.clone();
        tasks.spawn(async move { invoke_deliver(&invoker, &did).await });
    }
    let mut completed = 0;
    while let Some(joined) = tasks.join_next().await {
        let answer = joined.unwrap().unwrap();
        assert_eq!(answer["status"], "ok");
        completed += 1;
    }
    assert_eq!(completed, 8);
    assert_eq!(calls.load(Ordering::SeqCst), 8);
    left.shutdown().await;
    right.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn late_stream_permit_gets_a_fresh_negotiation_deadline() {
    for expired in [false, true] {
        let mut owner = owner_table_fixture();
        let (commands, mut received) = mpsc::unbounded_channel();
        owner.endpoint.commands = commands;
        let endpoint = owner.endpoint.clone();
        let conn = ConnectionId::new_unchecked(701);
        let key = endpoint.key;
        let connection = table_connection(key, key.peer_id, Role::Primary, true, Duration::ZERO);
        let client = Libp2pClient {
            key,
            conn,
            eligible: connection.eligible.clone(),
            endpoint: endpoint.clone(),
        };
        owner.connections.insert(conn, connection);
        let semaphore = endpoint
            .slots
            .lock()
            .unwrap()
            .entry(key.peer_id)
            .or_default()
            .outbound
            .clone();
        let mut permits = Vec::new();
        for _ in 0..4 {
            permits.push(semaphore.clone().try_acquire_owned().unwrap());
        }
        let started = Instant::now();
        let mut opening = Box::pin(endpoint.open_stream(&client, false, false));
        assert!(libp2p::futures::poll!(&mut opening).is_pending());
        let margin = Duration::from_millis(1);
        tokio::time::advance(
            CARRIER_PEER_LINE_WAIT - if expired { Duration::ZERO } else { margin },
        )
        .await;
        drop(permits.pop());
        if expired {
            let error = match libp2p::futures::poll!(&mut opening) {
                std::task::Poll::Ready(Err(error)) => error,
                _ => panic!("an expired local wait must return CarrierStreamBusy"),
            };
            assert!(error.is::<CarrierStreamBusy>());
            assert!(
                received.try_recv().is_err(),
                "expired wait sent an open command"
            );
        } else {
            assert!(libp2p::futures::poll!(&mut opening).is_pending());
            let command = received.try_recv().expect("released permit sends an open");
            let Command::Open { until, .. } = &command else {
                panic!("expected stream open");
            };
            assert_eq!(*until, Instant::now() + CARRIER_PEER_LINE_WAIT);
            // Delay the owner beyond the original local wait, as a real negotiation can be.
            tokio::time::advance(margin * 2).await;
            assert!(Instant::now() > started + CARRIER_PEER_LINE_WAIT);
            assert!(owner.command(command).await);
            assert_eq!(
                owner.opens.len(),
                1,
                "owner rejected the fresh negotiation budget"
            );
            assert!(libp2p::futures::poll!(&mut opening).is_pending());
        }
        assert!(client.eligible.load(Ordering::Acquire));
        assert_eq!(owner.connections[&conn].role, Role::Primary);
    }
}

#[tokio::test]
async fn stream_permit_wait_does_not_drop_a_live_connection() {
    let left_dir = tempfile::tempdir().unwrap();
    let right_dir = tempfile::tempdir().unwrap();
    let left_registry = Arc::new(ProviderRegistry::new());
    let right_registry = Arc::new(ProviderRegistry::new());
    let started = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    right_registry
        .register_sub_provider(
            "collaboration-direct",
            Arc::new(GateProvider {
                started: started.clone(),
                release: release.clone(),
            }),
        )
        .await
        .unwrap();
    let left = fixture(162, left_dir.path(), &left_registry, false)
        .await
        .unwrap();
    let right = fixture(163, right_dir.path(), &right_registry, false)
        .await
        .unwrap();
    left.endpoint.remember(right.address.clone());
    let invoker = Arc::new(Libp2pCarrierProviderInvoker::new(
        left.endpoint.clone(),
        Arc::downgrade(&left_registry),
    ));
    let did = right.endpoint.did();
    let mut live = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let invoker = Arc::clone(&invoker);
        let did = did.clone();
        live.spawn(async move { invoke_deliver(&invoker, &did).await });
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while started.load(Ordering::SeqCst) < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("four live calls entered the provider");
    let extra = invoke_deliver(&invoker, &did).await;
    assert!(extra.is_err(), "a fifth call took a live slot: {extra:?}");
    release.store(true, Ordering::SeqCst);
    let mut completed = 0;
    while let Some(joined) = live.join_next().await {
        assert!(joined.unwrap().is_ok(), "a live call was dropped");
        completed += 1;
    }
    assert_eq!(completed, 4);
    let again = invoke_deliver(&invoker, &did).await.unwrap();
    assert_eq!(again["status"], "ok");
    left.shutdown().await;
    right.shutdown().await;
}

#[tokio::test]
async fn answer_wait_shorter_than_the_permit_wait_keeps_live_calls() {
    let left_dir = tempfile::tempdir().unwrap();
    let right_dir = tempfile::tempdir().unwrap();
    let left_registry = Arc::new(ProviderRegistry::new());
    let right_registry = Arc::new(ProviderRegistry::new());
    let started = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    right_registry
        .register_sub_provider(
            "collaboration-direct",
            Arc::new(GateProvider {
                started: started.clone(),
                release: release.clone(),
            }),
        )
        .await
        .unwrap();
    let left = fixture(164, left_dir.path(), &left_registry, false)
        .await
        .unwrap();
    let right = fixture(165, right_dir.path(), &right_registry, false)
        .await
        .unwrap();
    left.endpoint.remember(right.address.clone());
    let invoker = Arc::new(Libp2pCarrierProviderInvoker::new(
        left.endpoint.clone(),
        Arc::downgrade(&left_registry),
    ));
    let did = right.endpoint.did();
    let mut live = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let invoker = Arc::clone(&invoker);
        let did = did.clone();
        live.spawn(async move { invoke_deliver(&invoker, &did).await });
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while started.load(Ordering::SeqCst) < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("four live calls entered the provider");
    let extra = peer_route::Route(invoker.as_ref())
        .invoke_peer_did(
            &did,
            &Some(400),
            3,
            &invocation("collaboration-direct"),
            deliver_request("collaboration-direct", "eA=="),
        )
        .await;
    assert!(
        extra.is_err(),
        "the short answer wait should fail while permits are held: {extra:?}"
    );
    release.store(true, Ordering::SeqCst);
    let mut completed = 0;
    while let Some(joined) = live.join_next().await {
        assert!(joined.unwrap().is_ok(), "a live call was dropped");
        completed += 1;
    }
    assert_eq!(completed, 4);
    let again = invoke_deliver(&invoker, &did).await.unwrap();
    assert_eq!(again["status"], "ok");
    left.shutdown().await;
    right.shutdown().await;
}

#[tokio::test]
async fn unauthenticated_hold_is_refused_and_the_connection_can_be_evicted() {
    let server_dir = tempfile::tempdir().unwrap();
    let attacker_dir = tempfile::tempdir().unwrap();
    let fresh_dir = tempfile::tempdir().unwrap();
    let server_registry = Arc::new(ProviderRegistry::new());
    let attacker_registry = Arc::new(ProviderRegistry::new());
    let fresh_registry = Arc::new(ProviderRegistry::new());
    let server = fixture(170, server_dir.path(), &server_registry, false)
        .await
        .unwrap();
    let attacker = fixture(171, attacker_dir.path(), &attacker_registry, false)
        .await
        .unwrap();
    let before = server.endpoint.observations.snapshot().len();
    let client = attacker
        .endpoint
        .connect(server.address.clone(), 2)
        .await
        .unwrap();
    server
        .endpoint
        .observations
        .wait(|events| {
            events[before..]
                .iter()
                .any(|event| matches!(event, observe::Event::Established(_, _)))
        })
        .await
        .expect("server accepted the peer");
    let established = server.endpoint.observations.snapshot()[before..]
        .iter()
        .find_map(|event| match event {
            observe::Event::Established(_, id) => Some(*id),
            _ => None,
        })
        .expect("server accepted the peer");
    let opened = tokio::time::timeout(Duration::from_secs(3), attacker.endpoint.open_hold(&client))
        .await
        .expect("hold negotiation finished");
    assert!(opened.is_err(), "unauthenticated hold was accepted");
    server
        .endpoint
        .observations
        .wait(|events| {
            events
                .iter()
                .any(|event| matches!(event, observe::Event::Terminal(id) if *id == established))
        })
        .await
        .expect("held connection was not evicted");
    let fresh = fixture(172, fresh_dir.path(), &fresh_registry, false)
        .await
        .unwrap();
    fresh
        .endpoint
        .connect(server.address.clone(), 2)
        .await
        .expect("eviction left no inbound slot");
    fresh.shutdown().await;
    attacker.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn discover_uses_the_bounded_cache_and_not_the_address_book() {
    let dirs = [
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    ];
    let registries: Vec<_> = (0..3).map(|_| Arc::new(ProviderRegistry::new())).collect();
    let server = fixture(180, dirs[0].path(), &registries[0], true)
        .await
        .unwrap();
    let target = fixture(181, dirs[1].path(), &registries[1], false)
        .await
        .unwrap();
    let client = fixture(182, dirs[2].path(), &registries[2], false)
        .await
        .unwrap();
    target
        .endpoint
        .dial(server.address.clone(), 2)
        .await
        .unwrap();
    client
        .endpoint
        .dial(server.address.clone(), 2)
        .await
        .unwrap();
    target
        .endpoint
        .register("carrier-proof", server.address.key)
        .await
        .unwrap();
    let discovered = client
        .endpoint
        .discover(
            &target.endpoint.did(),
            "carrier-proof",
            server.address.key,
            2,
        )
        .await
        .unwrap();
    assert!(discovered.addrs.contains(&target.address.addrs[0]));
    assert!(
        !client
            .endpoint
            .book
            .0
            .lock()
            .expect("Carrier address book")
            .by_peer
            .contains_key(&target.address.key),
        "discover pinned the address outside the bounded cache"
    );
    client
        .endpoint
        .connect(target.address.key.into(), 2)
        .await
        .expect("plain key did not resolve through the bounded cache");
    client.shutdown().await;
    target.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn libp2p_file_fetch_receives_the_artifact_bytes() {
    let server_dir = tempfile::tempdir().unwrap();
    let client_dir = tempfile::tempdir().unwrap();
    let bytes = b"libp2p file proof";
    let artifacts = super::super::publisher_artifacts_path(server_dir.path());
    std::fs::create_dir_all(&artifacts).unwrap();
    std::fs::write(artifacts.join("proof.bin"), bytes).unwrap();
    let server_registry = Arc::new(ProviderRegistry::new());
    let client_registry = Arc::new(ProviderRegistry::new());
    let server = fixture(190, server_dir.path(), &server_registry, false)
        .await
        .unwrap();
    let client = fixture(191, client_dir.path(), &client_registry, false)
        .await
        .unwrap();
    let connected = client
        .endpoint
        .connect(server.address.clone(), 2)
        .await
        .unwrap();
    let mut received = Vec::new();
    connected
        .fetch_file_to(
            "proof.bin",
            &mut received,
            bytes.len() as u64,
            &mut |_, _| Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(received, bytes);
    client.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn iroh_only_targets_and_operations_are_refused() {
    let left_dir = tempfile::tempdir().unwrap();
    let right_dir = tempfile::tempdir().unwrap();
    let left_registry = Arc::new(ProviderRegistry::new());
    let right_registry = Arc::new(ProviderRegistry::new());
    let left = fixture(192, left_dir.path(), &left_registry, false)
        .await
        .unwrap();
    let right = fixture(193, right_dir.path(), &right_registry, false)
        .await
        .unwrap();
    let client = left
        .endpoint
        .connect(right.address.clone(), 2)
        .await
        .unwrap();
    let opened = std::sync::atomic::AtomicBool::new(false);
    let model = peer_wire::exchange::<Libp2pCarrierProviderInvoker>(
        &client,
        &invocation("model"),
        deliver_request("model", "eA=="),
        &opened,
    )
    .await
    .unwrap_err();
    assert!(
        model
            .to_string()
            .contains("target requires the Iroh Carrier adapter"),
        "{model:#}"
    );
    assert!(model
        .chain()
        .any(|cause| cause.to_string() == "unauthorized_provider_target"));
    let (mut send, recv) = <Libp2pCarrierProviderInvoker as CarrierPeerRoute>::open(&client)
        .await
        .unwrap();
    super::super::write_json_line(&mut send, &serde_json::json!({"op":"browser_engine_media"}))
        .await
        .unwrap();
    <Libp2pCarrierProviderInvoker as CarrierPeerRoute>::finish(&mut send)
        .await
        .unwrap();
    let mut reader = tokio::io::BufReader::new(recv);
    let mut line = String::new();
    tokio::time::timeout(
        Duration::from_secs(2),
        tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
    )
    .await
    .expect("refusal reply")
    .unwrap();
    let refusal: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(refusal["code"], "unauthorized_provider_target");
    assert_eq!(
        refusal["error"],
        "operation requires the Iroh Carrier adapter"
    );
    left.shutdown().await;
    right.shutdown().await;
}

#[tokio::test]
async fn handshake_upgrade_times_out_a_silent_connection() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    let node = fixture(194, dir.path(), &registry, false).await.unwrap();
    let mut ip = None;
    let mut port = None;
    for part in node.address.addrs[0].iter() {
        match part {
            libp2p::multiaddr::Protocol::Ip4(value) => ip = Some(std::net::IpAddr::V4(value)),
            libp2p::multiaddr::Protocol::Tcp(value) => port = Some(value),
            _ => {}
        }
    }
    let socket = std::net::SocketAddr::new(ip.unwrap(), port.unwrap());
    let mut stream = tokio::net::TcpStream::connect(socket).await.unwrap();
    let started = std::time::Instant::now();
    let mut buf = [0u8; 8];
    let read = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::io::AsyncReadExt::read(&mut stream, &mut buf),
    )
    .await;
    let elapsed = started.elapsed();
    assert!(read.is_ok(), "silent handshake stayed open for {elapsed:?}");
    assert!(
        elapsed >= Duration::from_millis(700),
        "closed before the handshake deadline: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "handshake deadline did not fire: {elapsed:?}"
    );
    node.shutdown().await;
}

#[tokio::test]
async fn start_in_process_selects_the_named_backend() {
    assert_eq!(CarrierBackend::default(), CarrierBackend::Iroh);
    let (libp2p_key, libp2p_did) = elastos_identity::derive_did(&[195; 32]);
    let libp2p_dir = tempfile::tempdir().unwrap();
    let libp2p_registry = Arc::new(ProviderRegistry::new());
    let node = CarrierBackend::Libp2p
        .start_in_process(
            &libp2p_key,
            libp2p_dir.path().to_path_buf(),
            &libp2p_registry,
        )
        .await
        .unwrap();
    let SelectedCarrierNode::Libp2p(node) = node else {
        panic!("Libp2p selection started another backend");
    };
    assert_eq!(node.endpoint.did(), libp2p_did);
    assert!(libp2p_registry.carrier_invoker_registered().await);
    assert!(libp2p_registry
        .sub_provider_schemes()
        .await
        .iter()
        .any(|scheme| scheme == "peer"));
    let registered = libp2p_registry
        .registration_for_uri("elastos://peer")
        .await
        .expect("peer provider");
    assert_eq!(registered.provider, "carrier-gossip");
    let answer = Libp2pCarrierGossipProvider::new(node.endpoint.clone())
        .send_raw(&serde_json::json!({"op":"init"}))
        .await
        .unwrap();
    assert_eq!(answer["status"], "ok");
    assert_eq!(answer["data"]["node_id"], libp2p_did);
    node.shutdown().await;

    let (iroh_key, _) = elastos_identity::derive_did(&[196; 32]);
    let iroh_dir = tempfile::tempdir().unwrap();
    let iroh_registry = Arc::new(ProviderRegistry::new());
    let iroh = CarrierBackend::Iroh
        .start_in_process(&iroh_key, iroh_dir.path().to_path_buf(), &iroh_registry)
        .await
        .unwrap();
    assert!(matches!(iroh, SelectedCarrierNode::Iroh(_)));
    assert!(iroh_registry.carrier_invoker_registered().await);
    iroh.shutdown().await;
}

#[tokio::test]
async fn gossip_join_exact_validates_peers_and_does_not_join_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    let node = fixture(197, dir.path(), &registry, false).await.unwrap();
    let provider = Libp2pCarrierGossipProvider::new(node.endpoint.clone());
    let invalid = provider
        .send_raw(&serde_json::json!({
            "op": "gossip_join_exact",
            "topic": "__test/exact-invalid",
            "peers": ["not-a-did"]
        }))
        .await
        .unwrap();
    assert_eq!(invalid["status"], "error");
    assert_eq!(invalid["code"], "invalid_peer");
    let offline = provider
        .send_raw(&serde_json::json!({
            "op": "gossip_join_exact",
            "topic": "__test/exact-offline",
            "peers": [peer_key(198).did()]
        }))
        .await
        .unwrap();
    assert_eq!(offline["status"], "error");
    assert_eq!(offline["code"], "peer_unavailable");
    assert!(node.endpoint.state.lock().await.joined.is_empty());
    let joined = provider
        .send_raw(&serde_json::json!({
            "op": "gossip_join_exact",
            "topic": "__test/exact-empty",
            "peers": []
        }))
        .await
        .unwrap();
    assert_eq!(joined["status"], "ok");
    assert!(node
        .endpoint
        .state
        .lock()
        .await
        .joined
        .contains("__test/exact-empty"));
    let again = provider
        .send_raw(&serde_json::json!({
            "op": "gossip_join_exact",
            "topic": "__test/exact-empty",
            "peers": [peer_key(199).did()]
        }))
        .await
        .unwrap();
    assert_eq!(again["code"], "already_joined");
    let ticket = provider
        .send_raw(&serde_json::json!({"op": "get_ticket"}))
        .await
        .unwrap();
    assert_eq!(ticket["data"]["node_id"], node.endpoint.did());
    assert!(!ticket["data"]["ticket"].as_str().unwrap().is_empty());
    let peers = provider
        .send_raw(&serde_json::json!({
            "op": "gossip_join_peers",
            "topic": "__test/not-joined",
            "peers": ["not-a-did"]
        }))
        .await
        .unwrap();
    assert_eq!(peers["code"], "not_joined");
    node.shutdown().await;
}

#[tokio::test]
async fn gossip_join_peers_returns_the_joined_topic() {
    let left_dir = tempfile::tempdir().unwrap();
    let right_dir = tempfile::tempdir().unwrap();
    let left_registry = Arc::new(ProviderRegistry::new());
    let right_registry = Arc::new(ProviderRegistry::new());
    let left = fixture(201, left_dir.path(), &left_registry, false)
        .await
        .unwrap();
    let right = fixture(202, right_dir.path(), &right_registry, false)
        .await
        .unwrap();
    left.endpoint.remember(right.address.clone());
    let provider = Libp2pCarrierGossipProvider::new(left.endpoint.clone());
    let topic = "__test/join-peers";
    assert_eq!(
        provider
            .send_raw(&serde_json::json!({"op": "gossip_join", "topic": topic}))
            .await
            .unwrap()["status"],
        "ok"
    );
    let answer = provider
        .send_raw(&serde_json::json!({
            "op": "gossip_join_peers",
            "topic": topic,
            "peers": [right.endpoint.did()]
        }))
        .await
        .unwrap();
    assert_eq!(answer["status"], "ok");
    assert_eq!(answer["data"]["topic"], topic);
    left.shutdown().await;
    right.shutdown().await;
}
