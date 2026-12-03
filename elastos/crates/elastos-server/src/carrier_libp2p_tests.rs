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
    peer_wire::exchange::<Libp2pCarrierProviderInvoker>(
        &client,
        &invocation(target),
        deliver_request(target, "cHJvb2Y="),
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
        productive: if live {
            HashSet::from([1])
        } else {
            HashSet::new()
        },
        idle: None,
        retire_at: None,
        grace,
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
