//! What one sender may use of this Home: how long an answer waits for it, how
//! many of its requests run at once, and how long a request may be.

use super::*;
use crate::carrier::peer_receive::{
    read_request_line, FULL_AT_REQUESTS, SENDER_MAX_REQUESTS, UNKNOWN_SENDER_REQUEST_MAX_BYTES,
};

const WAIT: Duration = Duration::from_secs(10);

#[tokio::test(start_paused = true)]
async fn an_answer_ends_when_its_reader_takes_nothing_more() {
    let (mut peer, mut send) = tokio::io::duplex(1024);
    let begun = tokio::time::Instant::now();
    let answer = serde_json::json!({"ok": true, "data": "a".repeat(8 * 1024)});
    let ended = tokio::time::timeout(
        Duration::from_secs(3600),
        write_json_line(&mut send, &answer),
    )
    .await
    .expect("the answer waits without a limit");
    assert!(ended.unwrap_err().is::<tokio::time::error::Elapsed>());
    assert_eq!(begun.elapsed(), Duration::from_secs(30));
    // The peer still has what it could take before.
    drop(send);
    let mut taken = Vec::new();
    peer.read_to_end(&mut taken).await.unwrap();
    assert_eq!(taken.len(), 1024);
}

#[tokio::test(start_paused = true)]
async fn a_slow_reader_gets_its_whole_answer() {
    const PIECE: usize = 64 * 1024;
    let (mut peer, mut send) = tokio::io::duplex(PIECE);
    let bytes: Vec<u8> = (0..5 * PIECE + 7).map(|at| at as u8).collect();
    let begun = tokio::time::Instant::now();
    let writing = async {
        write_in_time(&mut send, &bytes).await.unwrap();
        drop(send);
    };
    let reading = async {
        let mut taken = Vec::new();
        let mut piece = vec![0; PIECE];
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let count = peer.read(&mut piece).await.unwrap();
            if count == 0 {
                return taken;
            }
            taken.extend_from_slice(&piece[..count]);
        }
    };
    let ((), taken) = tokio::join!(writing, reading);
    assert!(taken == bytes);
    assert!(
        begun.elapsed() > Duration::from_secs(60),
        "one limit for all"
    );
}

#[tokio::test(start_paused = true)]
async fn a_confirmation_that_never_comes_ends_its_wait() {
    let begun = tokio::time::Instant::now();
    let wait = confirmed_in_time(std::future::pending::<()>());
    tokio::time::timeout(Duration::from_secs(3600), wait)
        .await
        .expect("the confirmation has no limit");
    assert_eq!(begun.elapsed(), Duration::from_secs(30));
}

/// One request line of `size` bytes with its newline, read for a sender that
/// `known` answers for, and how much of it was left unread.
async fn read_line_of(
    size: usize,
    known: impl std::future::Future<Output = Option<bool>>,
) -> (std::io::Result<Result<String, Option<bool>>>, usize) {
    let mut line = vec![b'a'; size - 1];
    line.push(b'\n');
    let mut reader = &line[..];
    let read = read_request_line(&mut reader, CARRIER_PEER_REQUEST_MAX_BYTES, WAIT, known).await;
    (read, reader.len())
}

#[tokio::test]
async fn a_long_request_is_read_only_for_a_sender_with_a_permission() {
    let short = UNKNOWN_SENDER_REQUEST_MAX_BYTES as usize;
    let long = CARRIER_PEER_REQUEST_MAX_BYTES as usize;
    // A request of the usual size asks nobody who the sender is.
    let nobody_asks = async { panic!("looked up the sender of a short request") };
    let (read, _) = read_line_of(short, nobody_asks).await;
    assert_eq!(read.unwrap().unwrap().len(), short);
    // One byte more needs a permission. Without one the rest stays unread.
    for known in [Some(false), None] {
        let (read, left) = read_line_of(long, async { known }).await;
        assert_eq!(read.unwrap().unwrap_err(), known);
        assert_eq!(left, long - short - 1);
        let (read, _) = read_line_of(short + 1, async { known }).await;
        assert_eq!(read.unwrap().unwrap_err(), known);
    }
    for size in [short + 1, long] {
        let (read, _) = read_line_of(size, async { Some(true) }).await;
        assert_eq!(read.unwrap().unwrap().len(), size);
    }
    let (read, _) = read_line_of(long + 1, async { Some(true) }).await;
    assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

#[tokio::test(start_paused = true)]
async fn the_time_for_a_long_request_does_not_start_again() {
    let short = UNKNOWN_SENDER_REQUEST_MAX_BYTES as usize;
    let (mut peer, recv) = tokio::io::duplex(2 * short);
    let mut reader = BufReader::new(recv);
    let begun = tokio::time::Instant::now();
    let sending = async {
        tokio::time::sleep(Duration::from_secs(6)).await;
        peer.write_all(&vec![b'a'; short + 1]).await.unwrap();
        std::future::pending::<()>().await;
    };
    // The look at the contacts takes two seconds, which are not the sender's.
    let known = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        Some(true)
    };
    let read = read_request_line(&mut reader, CARRIER_PEER_REQUEST_MAX_BYTES, WAIT, known);
    let read = tokio::select! {
        read = read => read,
        () = sending => unreachable!(),
    };
    assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(begun.elapsed(), WAIT + Duration::from_secs(2));
}

/// A Home's file ALPN with a place count that the test holds too.
struct Served {
    server: Endpoint,
    address: iroh::EndpointAddr,
    places: SenderPlaces,
    accepting: tokio::task::JoinHandle<()>,
    node: CarrierNode,
    _home: tempfile::TempDir,
}

async fn served(seed: u8) -> Served {
    let home = tempfile::tempdir().unwrap();
    let (key, did) = elastos_identity::derive_did(&[seed; 32]);
    let node =
        start_isolated_carrier_node_with_registry(&key, &did, home.path().to_path_buf(), None)
            .await
            .unwrap();
    let server = Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![CARRIER_ALPN.to_vec()])
        .transport_config(carrier_transport_config())
        .bind()
        .await
        .unwrap();
    let address = wait_for_direct_endpoint_addr(&server).await;
    let places = SenderPlaces::default();
    let (incoming, state) = (server.clone(), node.gossip_state.clone());
    let (dir, counted) = (home.path().to_path_buf(), places.clone());
    let accepting = tokio::spawn(async move {
        while let Some(incoming) = incoming.accept().await {
            let connection = incoming.await.unwrap();
            let (dir, state, places) = (dir.clone(), state.clone(), counted.clone());
            tokio::spawn(async move {
                handle_file_connection(connection, &dir, None, state, places)
                    .await
                    .unwrap();
            });
        }
    });
    Served {
        server,
        address,
        places,
        accepting,
        node,
        _home: home,
    }
}

impl Served {
    async fn end(self) {
        self.accepting.abort();
        self.server.close().await;
        shutdown_test_carrier_node(self.node).await;
    }
}

async fn sender() -> Endpoint {
    Endpoint::builder(iroh::endpoint::presets::Minimal)
        .bind()
        .await
        .unwrap()
}

/// The answer to one request on a new stream of `connection`.
async fn ask(connection: &iroh::endpoint::Connection, request: &[u8]) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (mut send, recv) = connection.open_bi().await.unwrap();
        send.write_all(request).await.unwrap();
        send.finish().unwrap();
        let mut line = String::new();
        BufReader::new(recv).read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    })
    .await
    .expect("no answer")
}

/// A seed answers one `content_fetch` of each sender at a time, until the
/// whole content is sent.
#[tokio::test(start_paused = true)]
async fn a_seed_holds_one_whole_content_for_each_sender() {
    const SECOND: Duration = Duration::from_secs(1);
    let home = tempfile::tempdir().unwrap();
    serve_as_seed(home.path());
    let registry = Arc::new(ProviderRegistry::new());
    let bytes = vec![7; 4 * 1024];
    let store = WholeFileIpfsBackend {
        bytes: bytes.clone(),
    };
    registry
        .register_sub_provider("ipfs", Arc::new(store))
        .await
        .unwrap();
    let request = format!("{{\"op\":\"content_fetch\",\"cid\":\"{FIXTURE_CID}\"}}\n");
    let mut serving = tokio::task::JoinSet::new();
    let mut ask = |peer: u8| {
        let (client, server) = tokio::io::duplex(256);
        let (home, registry) = (home.path().to_path_buf(), registry.clone());
        // No peer here ever confirms its answer.
        let hooks = StreamHooks::HoldAnswer;
        serving.spawn(async move { serve_duplex(server, &home, &registry, peer, hooks).await });
        client
    };
    let (mut first, mut second, mut other) = (ask(211), ask(211), ask(212));
    first.write_all(request.as_bytes()).await.unwrap();
    assert_eq!(first.read_u64().await.unwrap(), bytes.len() as u64);
    // The first answer is under way, and its reader takes a long time.
    second.write_all(request.as_bytes()).await.unwrap();
    let early = tokio::time::timeout(SECOND, second.read_u64()).await;
    assert!(early.is_err(), "a second whole content for one sender");
    other.write_all(request.as_bytes()).await.unwrap();
    for (answer, whole) in [(&mut other, 8), (&mut first, 0), (&mut second, 8)] {
        let mut taken = Vec::new();
        tokio::time::timeout(SECOND, answer.read_to_end(&mut taken))
            .await
            .expect("an answer that was sent keeps the turn of the next one")
            .unwrap();
        assert!(taken[whole..] == bytes);
    }
}

const RELEASE_HEAD: &[u8] = b"{\"op\":\"release_head\"}\n";

#[tokio::test]
async fn one_sender_cannot_take_more_than_its_places() {
    let served = served(201).await;
    let (busy, other) = (sender().await, sender().await);
    let connect = |from: &Endpoint| {
        let (from, address) = (from.clone(), served.address.clone());
        async move { from.connect(address, CARRIER_ALPN).await.unwrap() }
    };
    let mut held: Vec<_> = (0..SENDER_MAX_REQUESTS)
        .map(|_| {
            let sender = *busy.id().as_bytes();
            served.places.take(sender, SENDER_MAX_REQUESTS).unwrap()
        })
        .collect();
    let first = connect(&busy).await;
    // Another connection of the same sender brings no places of its own.
    for connection in [first.clone(), connect(&busy).await] {
        let refused = ask(&connection, RELEASE_HEAD).await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(refused["code"], CARRIER_CONTENT_BUSY, "{refused}");
    }
    let answer = ask(&connect(&other).await, RELEASE_HEAD).await;
    assert_eq!(answer["error"], "no release published", "{answer}");
    held.pop();
    // More streams than an endpoint allows at first, one after the other: each
    // gives its place back when its answer is confirmed.
    for _ in 0..12 {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let answer = ask(&first, RELEASE_HEAD).await;
                if answer["error"] == "no release published" {
                    break;
                }
                assert_eq!(answer["code"], CARRIER_CONTENT_BUSY, "{answer}");
            }
        })
        .await
        .expect("the place did not come back");
    }
    drop(held);
    busy.close().await;
    other.close().await;
    served.end().await;
}

/// Many senders together get a limit too, and it shuts nobody out.
#[test]
fn a_full_home_works_on_one_request_of_each_sender() {
    let places = SenderPlaces::default();
    let sender = |at: usize| [at as u8; 32];
    let mut held: Vec<_> = (0..FULL_AT_REQUESTS)
        .map(|at| places.take(sender(at / 64), SENDER_MAX_REQUESTS).unwrap())
        .collect();
    assert!(places.take(sender(0), SENDER_MAX_REQUESTS).is_none());
    let late = places.take(sender(200), SENDER_MAX_REQUESTS).unwrap();
    assert!(places.take(sender(200), SENDER_MAX_REQUESTS).is_none());
    held.truncate(FULL_AT_REQUESTS - 2);
    assert!(places.take(sender(200), SENDER_MAX_REQUESTS).is_some());
    drop((held, late));
    let again = places.take(sender(0), 1).unwrap();
    assert!(places.take(sender(0), 1).is_none());
    drop(again);
}

/// A page starts its connections together. Each has a place until it is
/// admitted, so a whole grant of them fits, beside another request.
#[tokio::test]
async fn all_streams_of_a_browser_grant_may_start_together() {
    let served = served(208).await;
    let peer = sender().await;
    let connection = peer
        .connect(served.address.clone(), CARRIER_ALPN)
        .await
        .unwrap();
    let mut starting = Vec::new();
    for _ in 0..EXIT_GRANT_MAX_STREAMS {
        let (mut send, recv) = connection.open_bi().await.unwrap();
        // The rest of this line has not come yet, so the stream keeps its place.
        send.write_all(b"{\"op\":\"browser_exit_stream\"")
            .await
            .unwrap();
        starting.push((send, recv));
    }
    // Home takes streams in their order: all of the others are there by now.
    let answer = ask(&connection, RELEASE_HEAD).await;
    assert_eq!(answer["error"], "no release published", "{answer}");
    drop(starting);
    peer.close().await;
    served.end().await;
}

#[tokio::test]
async fn a_stream_that_no_home_opens_ends_the_connection() {
    let served = served(202).await;
    let peer = sender().await;
    let connection = peer
        .connect(served.address.clone(), CARRIER_ALPN)
        .await
        .unwrap();
    let mut one_way = connection.open_uni().await.unwrap();
    one_way.write_all(b"nobody reads this").await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(20), connection.closed())
        .await
        .expect("the connection keeps a stream that nobody reads");
    assert!(
        matches!(&ended, iroh::endpoint::ConnectionError::ApplicationClosed(close)
            if close.reason.as_ref() == b"one-way stream"),
        "{ended}"
    );
    peer.close().await;
    served.end().await;
}

#[tokio::test]
async fn gossip_peers_open_few_two_way_streams_and_file_peers_many() {
    let served = served(203).await;
    let peer = sender().await;
    let address = wait_for_direct_endpoint_addr(&served.node.endpoint).await;
    let gossip = peer
        .connect(address.clone(), iroh_gossip::ALPN)
        .await
        .unwrap();
    let mut open = Vec::new();
    for _ in 0..8 {
        open.push(gossip.open_bi().await.unwrap());
    }
    let ninth = tokio::time::timeout(Duration::from_millis(500), gossip.open_bi()).await;
    assert!(ninth.is_err(), "a ninth stream opened");
    let file = peer.connect(address, CARRIER_ALPN).await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        for _ in 0..80 {
            open.push(file.open_bi().await.unwrap());
        }
    })
    .await
    .expect("a contact's browser needs more streams");
    drop(open);
    peer.close().await;
    served.end().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_long_request_needs_a_permission_on_this_home() {
    let fixture = peer_did_route_fixture(204, 205).await;
    let home = fixture._remote_dir.path();
    // The fixture's Home sells what it publishes. This one first does not.
    let selling = std::fs::read(home.join("config.toml")).unwrap();
    std::fs::write(home.join("config.toml"), "").unwrap();
    let local_did = public_key_to_did(&fixture.local_node.endpoint.id()).unwrap();
    let ask = |size: usize| {
        fixture
            .local_registry
            .invoke_provider(peer_did_content_invocation(
                &fixture.remote_did,
                serde_json::json!({"op": "fetch", "cid": FIXTURE_CID, "note": "a".repeat(size)}),
            ))
    };
    let served = || fixture.remote_requests.lock().unwrap().len();
    // 64 KiB of content in base64 go through; no more than that does.
    ask((64 * 1024_usize).div_ceil(3) * 4).await.unwrap();
    assert_eq!(served(), 1);
    let refused = ask(100 * 1024).await.unwrap_err().to_string();
    assert!(refused.ends_with(CARRIER_PEER_REFUSED), "{refused}");
    // Being on the owner's list without a permission is not one.
    grant_peer(home, &local_did, &[]);
    ask(100 * 1024).await.unwrap_err();
    assert_eq!(served(), 1);
    grant_peer(home, &local_did, &["status.read"]);
    ask(100 * 1024).await.unwrap();
    assert_eq!(served(), 2);
    crate::operator_control::remove_peer(home, &local_did).unwrap();
    ask(100 * 1024).await.unwrap_err();
    // A Home that sells reads them for its buyers.
    std::fs::write(home.join("config.toml"), selling).unwrap();
    ask(100 * 1024).await.unwrap();
    assert_eq!(served(), 3);
    shutdown_test_carrier_node(fixture.remote_node).await;
    shutdown_test_carrier_node(fixture.local_node).await;
}

#[tokio::test]
async fn a_busy_sealing_home_does_not_answer_readable_busy() {
    let served = served(209).await;
    std::fs::write(
        served._home.path().join("config.toml"),
        "seal_before_connection = true\n",
    )
    .unwrap();
    assert!(crate::sealed::is_on(served._home.path()));
    let busy = sender().await;
    let held: Vec<_> = (0..SENDER_MAX_REQUESTS)
        .map(|_| {
            served
                .places
                .take(*busy.id().as_bytes(), SENDER_MAX_REQUESTS)
                .unwrap()
        })
        .collect();
    let connection = busy
        .connect(served.address.clone(), CARRIER_ALPN)
        .await
        .unwrap();
    let (mut send, recv) = connection.open_bi().await.unwrap();
    send.write_all(crate::sealed::stream::HELLO).await.unwrap();
    send.write_all(&[b'a'; 64]).await.unwrap();
    send.write_all(b"\"}\n").await.unwrap();
    send.finish().unwrap();
    let mut line = String::new();
    let read = tokio::time::timeout(
        Duration::from_secs(20),
        BufReader::new(recv).read_line(&mut line),
    )
    .await
    .expect("the busy stream ended");
    assert!(
        read.is_err() || !line.starts_with('{'),
        "a sealing Home wrote readable busy, which a sealed caller takes as not sealing: {line:?} {read:?}"
    );
    drop(held);
    busy.close().await;
    served.end().await;
}
