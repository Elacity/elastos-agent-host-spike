//! Route cache and failure ordering, with deterministic in-memory transport.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

#[derive(Clone)]
struct Client {
    usable: Arc<AtomicBool>,
    ack_fails: bool,
    open_error: bool,
    hold_open: bool,
    response: Option<serde_json::Value>,
    acknowledged: Arc<AtomicUsize>,
    streams: Arc<std::sync::Mutex<Vec<DuplexStream>>>,
}
impl Client {
    fn new(usable: bool, ack_fails: bool) -> Self {
        Self {
            usable: Arc::new(AtomicBool::new(usable)),
            ack_fails,
            open_error: false,
            hold_open: false,
            response: None,
            acknowledged: Arc::new(AtomicUsize::new(0)),
            streams: Arc::default(),
        }
    }
}
struct Endpoint {
    clients: Vec<Client>,
    dials: AtomicUsize,
}
struct Book;
impl PeerAddressBook<u8, u8> for Book {
    fn forget_addrs(&self, _: u8) {}
    fn remember_addrs(&self, _: u8, _: &[u8]) {}
}
struct Backend {
    endpoint: Endpoint,
    registry: Weak<ProviderRegistry>,
    clients: Mutex<BTreeMap<u8, Arc<Client>>>,
    routes: Mutex<BTreeMap<u8, RememberedPeerTicket<u8>>>,
}
impl Backend {
    fn new(clients: Vec<Client>) -> Self {
        Self {
            endpoint: Endpoint {
                clients,
                dials: AtomicUsize::new(0),
            },
            registry: Weak::new(),
            clients: Mutex::new(BTreeMap::new()),
            routes: Mutex::new(BTreeMap::new()),
        }
    }
}
#[async_trait::async_trait]
impl CarrierPeerRoute for Backend {
    type Endpoint = Endpoint;
    type Key = u8;
    type Addr = u8;
    type Book = Book;
    type Client = Client;
    type Send = WriteHalf<DuplexStream>;
    type Recv = ReadHalf<DuplexStream>;
    fn did_key(_: &str) -> Option<u8> {
        Some(1)
    }
    fn ticket_addrs(_: &str) -> Vec<u8> {
        vec![1]
    }
    fn addr_key(addr: &u8) -> u8 {
        *addr
    }
    fn endpoint_key(_: &Endpoint) -> u8 {
        0
    }
    fn observation(_: &Endpoint) -> Result<CarrierTransportObservation> {
        anyhow::bail!("unused loopback")
    }
    fn endpoint(&self) -> Option<&Endpoint> {
        Some(&self.endpoint)
    }
    fn book(&self) -> Option<&Book> {
        None
    }
    fn registry(&self) -> &Weak<ProviderRegistry> {
        &self.registry
    }
    fn clients(&self) -> &Mutex<BTreeMap<u8, Arc<Client>>> {
        &self.clients
    }
    fn routes(&self) -> &Mutex<BTreeMap<u8, RememberedPeerTicket<u8>>> {
        &self.routes
    }
    async fn dial(endpoint: &Endpoint, _: u8, _: u64) -> Result<Client> {
        let index = endpoint.dials.fetch_add(1, Ordering::SeqCst);
        Ok(endpoint.clients[index.min(endpoint.clients.len() - 1)].clone())
    }
    fn client_key(_: &Client) -> [u8; 32] {
        [7; 32]
    }
    fn client_usable(client: &Client) -> bool {
        client.usable.load(Ordering::Acquire)
    }
    type Guard = ();
    async fn guard_client(_: &Client) -> Result<()> {
        Ok(())
    }
    async fn transport_failed(client: &Client) -> Result<()> {
        client.acknowledged.fetch_add(1, Ordering::SeqCst);
        if client.ack_fails {
            anyhow::bail!("acknowledgement unavailable");
        }
        client.usable.store(false, Ordering::Release);
        Ok(())
    }
    async fn open(client: &Client) -> Result<(Self::Send, Self::Recv)> {
        if client.open_error {
            return Err(anyhow::anyhow!("stream refused").context(CarrierTransportFailure));
        }
        if client.hold_open {
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
        let (local, mut remote) = tokio::io::duplex(4096);
        if let Some(response) = &client.response {
            write_json_line(&mut remote, response).await?;
            remote.shutdown().await?;
        }
        client.streams.lock().unwrap().push(remote);
        let (recv, send) = tokio::io::split(local);
        Ok((send, recv))
    }
    async fn finish(send: &mut Self::Send) -> Result<()> {
        send.shutdown().await?;
        Ok(())
    }
}
#[tokio::test]
async fn cache_reacquires_unusable_dial_before_return() {
    let backend = Backend::new(vec![
        Client::new(false, false),
        Client::new(true, false),
        Client::new(true, false),
    ]);
    let client = Route(&backend)
        .connected_client(&backend.endpoint, 1, 1)
        .await
        .unwrap();
    assert!(Backend::client_usable(&client));
    assert_eq!(backend.endpoint.dials.load(Ordering::SeqCst), 2);
    client.usable.store(false, Ordering::Release);
    let next = Route(&backend)
        .connected_client(&backend.endpoint, 1, 1)
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&client, &next));
}
#[tokio::test]
async fn failure_acknowledgement_always_evicts_only_attempted_identity() {
    for ack_fails in [false, true] {
        for replacement in [false, true] {
            let attempted = Arc::new(Client::new(true, ack_fails));
            let newer = Arc::new(Client::new(true, false));
            let backend = Backend::new(vec![(*newer).clone()]);
            backend.clients.lock().await.insert(
                1,
                if replacement {
                    newer.clone()
                } else {
                    attempted.clone()
                },
            );
            assert_eq!(
                Route(&backend).failed_client(1, &attempted).await.is_err(),
                ack_fails
            );
            let clients = backend.clients.lock().await;
            if replacement {
                assert!(Arc::ptr_eq(clients.get(&1).unwrap(), &newer));
            } else {
                assert!(clients.is_empty());
            }
        }
    }
}
#[tokio::test(start_paused = true)]
async fn all_answer_timeouts_acknowledge_and_evict_even_on_ack_error() {
    for ticket in [false, true] {
        for bounded in [false, true] {
            for ack_fails in [false, true] {
                let client = Client::new(true, ack_fails);
                let backend = Backend::new(vec![client.clone()]);
                let invocation = ProviderInvocation {
                    source: "cache-test".into(),
                    target: if bounded {
                        "content"
                    } else {
                        "collaboration-direct"
                    }
                    .into(),
                    op: if bounded { "fetch" } else { "deliver" }.into(),
                    request: serde_json::Value::Null,
                    transfer: ProviderTransfer::Json,
                    range: None,
                    progress: None,
                    transport: ProviderInvocationTransport::Local,
                };
                let request = if bounded {
                    serde_json::json!({"op":"fetch","bounded_read":true,"cid":"test","offset":0,"length":1})
                } else {
                    serde_json::json!({"op":"deliver"})
                };
                let route = Route(&backend);
                let result = if ticket {
                    route
                        .invoke_ticket_endpoints(
                            vec![1],
                            None,
                            1,
                            if bounded { None } else { Some(10) },
                            &invocation,
                            request,
                        )
                        .await
                } else {
                    route
                        .invoke_peer_did("test", &Some(10), 1, &invocation, request)
                        .await
                };
                assert!(result.is_err());
                assert_eq!(client.acknowledged.load(Ordering::SeqCst), 1);
                assert!(backend.clients.lock().await.is_empty());
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn answer_deadline_during_a_silent_open_keeps_the_cached_client() {
    let mut client = Client::new(true, false);
    client.hold_open = true;
    let backend = Backend::new(vec![client.clone()]);
    let route = Route(&backend);
    let invocation = ProviderInvocation {
        source: "cache-test".into(),
        target: "collaboration-direct".into(),
        op: "deliver".into(),
        request: serde_json::Value::Null,
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: ProviderInvocationTransport::Local,
    };
    let result = route
        .invoke_peer_did(
            "test",
            &Some(10),
            1,
            &invocation,
            serde_json::json!({"op":"deliver"}),
        )
        .await;
    let Err(ProviderError::Io(err)) = result else {
        panic!("a silent open should hit the answer deadline: {result:?}");
    };
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(client.acknowledged.load(Ordering::SeqCst), 0);
    assert!(client.usable.load(Ordering::Acquire));
    assert_eq!(backend.clients.lock().await.len(), 1);
}

#[tokio::test]
async fn marked_open_errors_acknowledge_both_routes_and_provider_decisions_preserve_health() {
    for ticket in [false, true] {
        for decision in [None, Some("denied"), Some("unauthorized_provider_peer")] {
            let mut client = Client::new(true, false);
            client.open_error = decision.is_none();
            client.response = decision.map(
                |code| serde_json::json!({"ok":false,"code":code,"error":"private peer text"}),
            );
            let backend = Backend::new(vec![client.clone()]);
            let route = Route(&backend);
            let invocation = ProviderInvocation {
                source: "cache-test".into(),
                target: "collaboration-direct".into(),
                op: "deliver".into(),
                request: serde_json::Value::Null,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            };
            let request = serde_json::json!({"op":"deliver"});
            let result = if ticket {
                route
                    .invoke_ticket_endpoints(vec![1], None, 1, None, &invocation, request)
                    .await
            } else {
                route
                    .invoke_peer_did("test", &None, 1, &invocation, request)
                    .await
            };
            assert!(result.is_err());
            assert_eq!(
                client.acknowledged.load(Ordering::SeqCst),
                usize::from(decision.is_none())
            );
            assert_eq!(client.usable.load(Ordering::Acquire), decision.is_some());
            assert!(backend.clients.lock().await.is_empty());
        }
    }
}
