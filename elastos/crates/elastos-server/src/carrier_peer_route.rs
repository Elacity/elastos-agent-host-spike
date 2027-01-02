//! The one peer-DID route rule above every Carrier backend: the remembered
//! ticket cache, the dial order and the error taxonomy. A backend supplies
//! keys, addresses, an address book and stream transport; the wrapper owns policy.

use super::*;
use crate::collaboration_direct_messages::app_calls::APP_CALL_OP;
use crate::collaboration_direct_messages::app_inbox::APP_DELIVER_OP;
use crate::collaboration_direct_messages::DIRECT_MESSAGE_PROVIDER_SCHEME;

pub(super) const MAX_REMEMBERED_PEER_TICKETS: usize = 128;
pub(super) const REMEMBERED_PEER_TICKET_TTL: std::time::Duration =
    std::time::Duration::from_secs(600);

pub(super) struct RememberedPeerTicket<A> {
    pub(super) endpoints: Vec<A>,
    pub(super) remembered_at: std::time::Instant,
}

/// Where a backend's dial resolves a plain key to remembered addresses.
pub(super) trait PeerAddressBook<K, A> {
    fn forget_addrs(&self, key: K);
    fn remember_addrs(&self, key: K, endpoints: &[A]);
}

/// What a caller hears when no answer came. Never the peer's own words.
pub(super) fn peer_route_failed(cause: &str) -> ProviderError {
    ProviderError::Provider(format!(
        "Carrier provider invocation peer_did route failed: {cause}"
    ))
}

#[async_trait::async_trait]
pub(super) trait CarrierPeerRoute: Send + Sync {
    type Endpoint: Send + Sync;
    type Key: Copy + Ord + Send + Sync;
    type Addr: Clone + PartialEq + From<Self::Key> + Send + Sync;
    type Book: PeerAddressBook<Self::Key, Self::Addr> + Send + Sync;
    type Client: Send + Sync;

    fn did_key(did: &str) -> Option<Self::Key>;
    fn ticket_addrs(ticket: &str) -> Vec<Self::Addr>;
    fn addr_key(addr: &Self::Addr) -> Self::Key;
    fn endpoint_key(endpoint: &Self::Endpoint) -> Self::Key;
    fn observation(endpoint: &Self::Endpoint) -> Result<CarrierTransportObservation>;
    fn endpoint(&self) -> Option<&Self::Endpoint>;
    fn book(&self) -> Option<&Self::Book>;
    fn registry(&self) -> &Weak<ProviderRegistry>;
    fn clients(&self) -> &PeerClientCache<Self::Key, Self::Client>;
    fn routes(&self) -> &Mutex<BTreeMap<Self::Key, RememberedPeerTicket<Self::Addr>>>;
    async fn dial(
        endpoint: &Self::Endpoint,
        addr: Self::Addr,
        timeout_secs: u64,
    ) -> Result<Self::Client>;
    /// A client for a peer on this same computer. None: this node has no line
    /// to it, and [`dial`](Self::dial) looks for it. An error is final.
    async fn dial_here(&self, key: Self::Key, timeout_secs: u64) -> Option<Result<Self::Client>>;
    type Send: tokio::io::AsyncWrite + Unpin + Send;
    type Recv: tokio::io::AsyncRead + Unpin + Send;
    fn client_key(client: &Self::Client) -> [u8; 32];
    /// A failure here is marked [`CarrierNothingSent`].
    async fn open(client: &Self::Client) -> Result<(Self::Send, Self::Recv)>;
    /// Whether this side knows that the connection is over.
    fn is_closed(client: &Self::Client) -> bool;
    async fn finish(send: &mut Self::Send) -> Result<()>;

    /// The part of a remembered address this node may dial: a backend with a
    /// dial restriction, such as a relay pin, removes what it would refuse.
    fn dialable_addr(&self, addr: Self::Addr) -> Self::Addr;
    /// Why a peer-DID dial found no route, for the caller's refusal.
    async fn no_route_reason(&self, endpoint: &Self::Endpoint) -> &'static str;
    /// Whether the client's selected path goes through a relay, when known.
    fn selected_path_is_relay(client: &Self::Client) -> Option<bool>;
    /// The peer a client reaches, for diagnostics.
    fn client_peer(client: &Self::Client) -> String;
}

/// Policy belongs to this wrapper; backend implementations supply transport only.
pub(super) struct Route<'a, B: CarrierPeerRoute>(pub(super) &'a B);

impl<B: CarrierPeerRoute> std::ops::Deref for Route<'_, B> {
    type Target = B;
    fn deref(&self) -> &B {
        self.0
    }
}

impl<B: CarrierPeerRoute> Route<'_, B> {
    pub(super) fn endpoint_matches_peer(endpoint: &B::Addr, peer_did: &str) -> bool {
        B::did_key(peer_did).is_some_and(|public_key| B::addr_key(endpoint) == public_key)
    }

    pub(super) async fn connected_client(
        &self,
        peer_endpoint: &B::Endpoint,
        addr: B::Addr,
        timeout_secs: u64,
    ) -> Result<Arc<B::Client>> {
        let peer = B::addr_key(&addr);
        let dial = async {
            let (client, way) = match self.dial_here(peer, timeout_secs).await {
                Some(client) => (client?, "pipe"),
                None => (B::dial(peer_endpoint, addr, timeout_secs).await?, "usual"),
            };
            tracing::debug!(way, peer = %B::client_peer(&client), "Carrier peer connected");
            Ok(client)
        };
        self.clients()
            .connected_client_with(peer, B::is_closed, dial)
            .await
    }

    pub(super) async fn forget_peer(&self, peer: B::Key) {
        self.clients().forget(peer).await;
    }

    pub(super) async fn remembered_ticket_endpoints(&self, peer: &B::Key) -> Option<Vec<B::Addr>> {
        self.remembered_ticket_endpoints_at(peer, std::time::Instant::now())
            .await
    }

    pub(super) async fn remembered_ticket_endpoints_at(
        &self,
        peer: &B::Key,
        now: std::time::Instant,
    ) -> Option<Vec<B::Addr>> {
        let mut routes = self.routes().lock().await;
        routes.retain(|key, route| {
            let current = now.duration_since(route.remembered_at) < REMEMBERED_PEER_TICKET_TTL;
            if !current {
                if let Some(lookup) = self.book() {
                    lookup.forget_addrs(*key);
                }
            }
            current
        });
        routes.get(peer).map(|route| route.endpoints.clone())
    }

    pub(super) async fn forget_peer_ticket(&self, peer: B::Key, attempted: &[B::Addr]) {
        let mut routes = self.routes().lock().await;
        if routes
            .get(&peer)
            .is_none_or(|route| route.endpoints != attempted)
        {
            return;
        }
        routes.remove(&peer);
        if let Some(lookup) = self.book() {
            lookup.forget_addrs(peer);
        }
    }

    pub(super) async fn invoke_loopback_provider(
        &self,
        peer_endpoint: &B::Endpoint,
        invocation: &ProviderInvocation,
        request: serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        let registry = self.registry().upgrade().ok_or_else(|| {
            ProviderError::Unavailable(
                "Carrier loopback provider registry is unavailable".to_string(),
            )
        })?;
        let message: CarrierMessage = serde_json::from_value(carrier_provider_invoke_message(
            invocation, request,
        ))
        .map_err(|err| {
            ProviderError::Provider(format!(
                "Carrier loopback invocation encoding failed: {err}"
            ))
        })?;
        let response = carrier_provider_invoke_registry(
            &registry,
            &message.data,
            &B::observation(peer_endpoint).map_err(|err| {
                ProviderError::Provider(format!("Carrier loopback identity is invalid: {err}"))
            })?,
            CarrierProviderCaller::Loopback,
            None,
        )
        .await
        .map_err(|err| {
            ProviderError::Provider(format!(
                "Carrier loopback provider invocation failed: {err}"
            ))
        })?;
        carrier_provider_invoke_result(&invocation.target, &invocation.op, response)
            .map_err(carrier_loopback_provider_error)
    }

    pub(super) async fn invoke_ticket_endpoints(
        &self,
        endpoints: Vec<B::Addr>,
        peer_did: Option<&str>,
        timeout_secs: u64,
        reply_wait_ms: Option<u64>,
        invocation: &ProviderInvocation,
        request: serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        let peer_endpoint = self.endpoint().ok_or_else(|| {
            ProviderError::Unavailable(
                "Carrier peer routing is not available on this Runtime".to_string(),
            )
        })?;
        let mut endpoints = endpoints;
        if endpoints.is_empty() {
            return Err(ProviderError::Provider(
                "Carrier provider invocation connect_ticket has no endpoints".to_string(),
            ));
        }
        if let Some(peer_did) = peer_did {
            endpoints.retain(|endpoint| Self::endpoint_matches_peer(endpoint, peer_did));
            if endpoints.is_empty() {
                return Err(ProviderError::Provider(
                    "Carrier provider invocation peer_did does not match connect_ticket"
                        .to_string(),
                ));
            }
        }
        if endpoints
            .iter()
            .any(|endpoint| B::addr_key(endpoint) == B::endpoint_key(peer_endpoint))
        {
            return self
                .invoke_loopback_provider(peer_endpoint, invocation, request)
                .await;
        }

        let mut errors = Vec::new();
        // An effect-free bounded read whose every endpoint failed only
        // in transit reports a typed I/O error, so its caller may repeat it.
        let bounded = bounded_content_fetch(invocation, &request);
        let mut transit_kind = Some(std::io::ErrorKind::ConnectionAborted);
        let mut connected = false;
        let mut queue: VecDeque<_> = endpoints.into_iter().enumerate().collect();
        let mut dialled_again = false;
        while let Some((index, endpoint)) = queue.pop_front() {
            let peer = B::addr_key(&endpoint);
            let again = endpoint.clone();
            match self
                .connected_client(peer_endpoint, endpoint, timeout_secs)
                .await
            {
                Ok(client) => {
                    let connected_before = std::mem::replace(&mut connected, true);
                    // A later stream failure is different from a ticket that
                    // never connected. Only the latter needs plain-key lookup.
                    transit_kind = transit_kind.map(|_| std::io::ErrorKind::ConnectionReset);
                    let invoke = peer_wire::exchange::<B>(&client, invocation, request.clone());
                    // A bounded Content read carries no effect, so its answer
                    // gets the same budget as the connect and a silent holder
                    // yields to the next one. PeerDid also honors the caller's
                    // answer wait. Other operations keep an open-ended answer
                    // because cutting it could discard a completed receipt.
                    let result = if let Some(wait) =
                        carrier_ticket_answer_wait(timeout_secs, reply_wait_ms, bounded)
                    {
                        match tokio::time::timeout(wait, invoke).await {
                            Ok(result) => result,
                            Err(_)
                                if reply_wait_ms.is_some_and(|wait_ms| {
                                    !bounded || wait_ms <= timeout_secs.saturating_mul(1_000)
                                }) =>
                            {
                                // A PeerDid answer deadline ends the call even
                                // when the peer address came from a ticket.
                                self.forget_peer(peer).await;
                                return Err(ProviderError::Io(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "Carrier provider answer wait passed",
                                )));
                            }
                            Err(_) => {
                                self.forget_peer(peer).await;
                                errors.push(format!(
                                    "ticket[{index}] response deadline of {timeout_secs}s passed"
                                ));
                                transit_kind = transit_kind.map(|_| std::io::ErrorKind::TimedOut);
                                // The holder was reached. Its other addresses
                                // are connect alternatives, so this bounded
                                // attempt ends before the caller selects the next holder.
                                break;
                            }
                        }
                    } else {
                        invoke.await
                    };
                    match result {
                        Ok(response) => return Ok(response),
                        // Not a byte left on this connection, so the same
                        // address gets one fresh one.
                        Err(err) if !bounded && err.is::<CarrierNothingSent>() => {
                            self.clients().forget_client(peer, &client).await;
                            connected = connected_before;
                            errors.push(carrier_provider_public_connect_error(index, &err));
                            if !std::mem::replace(&mut dialled_again, true) {
                                queue.push_front((index, again));
                            }
                        }
                        Err(err) => {
                            self.forget_peer(peer).await;
                            errors.push(carrier_provider_public_invoke_error(index, &err));
                            if err.downcast_ref::<CarrierTransportFailure>().is_none() {
                                transit_kind = None;
                            }
                            // A connected bounded read ends this holder attempt;
                            // alternate addresses only recover a failed connect.
                            // A lost create reply may hide accepted work. A later
                            // endpoint's refusal cannot settle that first attempt.
                            // The same is true for an app's message and for a
                            // question of one app to another.
                            if bounded
                                || matches!(
                                    (invocation.target.as_str(), invocation.op.as_str()),
                                    ("model", "runs_create")
                                        | (
                                            DIRECT_MESSAGE_PROVIDER_SCHEME,
                                            APP_DELIVER_OP | APP_CALL_OP
                                        )
                                        // It may hold an app's message.
                                        | (crate::sealed::call::TARGET, _)
                                )
                            {
                                break;
                            }
                        }
                    }
                }
                Err(err) => errors.push(carrier_provider_public_connect_error(index, &err)),
            }
        }

        if !connected && !bounded {
            return Err(ProviderError::Unavailable(
                "no verified Carrier route to the requested peer".to_string(),
            ));
        }
        let message = format!(
            say!("server.carrier_provider_invocation_failed_errors"),
            errors = errors.join(" | ")
        );
        Err(match transit_kind.filter(|_| bounded) {
            Some(kind) => ProviderError::Io(std::io::Error::new(kind, message)),
            None => ProviderError::Provider(message),
        })
    }

    pub(super) async fn remember_ticket_route(
        &self,
        peer_did: &str,
        ticket: &str,
    ) -> std::result::Result<(), ProviderError> {
        let peer = B::did_key(peer_did).ok_or_else(|| {
            ProviderError::Provider("Carrier provider invocation peer_did is invalid".into())
        })?;
        let endpoints = B::ticket_addrs(ticket);
        if endpoints.is_empty() {
            return Err(ProviderError::Provider(
                "Carrier provider invocation connect_ticket has no endpoints".into(),
            ));
        }
        if endpoints.iter().any(|addr| B::addr_key(addr) != peer) {
            return Err(ProviderError::Provider(
                "Carrier provider invocation peer_did does not match connect_ticket".into(),
            ));
        }
        // Keep only what this node may dial, so a ticket naming a foreign
        // relay cannot make a pinned dial refuse.
        let endpoints: Vec<B::Addr> = endpoints
            .into_iter()
            .map(|addr| self.dialable_addr(addr))
            .collect();
        let lookup = self.book().ok_or_else(|| {
            ProviderError::Unavailable(
                "Carrier peer routing is not available on this Runtime".into(),
            )
        })?;
        let mut routes = self.routes().lock().await;
        let now = std::time::Instant::now();
        routes.retain(|key, route| {
            let current = now.duration_since(route.remembered_at) < REMEMBERED_PEER_TICKET_TTL;
            if !current {
                lookup.forget_addrs(*key);
            }
            current
        });
        if !routes.contains_key(&peer) && routes.len() >= MAX_REMEMBERED_PEER_TICKETS {
            let oldest = routes
                .iter()
                .min_by_key(|(_, route)| route.remembered_at)
                .map(|(key, _)| *key)
                .expect("a full ticket cache has an oldest entry");
            routes.remove(&oldest);
            lookup.forget_addrs(oldest);
        }
        lookup.remember_addrs(peer, &endpoints);
        routes.insert(
            peer,
            RememberedPeerTicket {
                endpoints,
                remembered_at: now,
            },
        );
        Ok(())
    }

    pub(super) async fn invoke_peer_did(
        &self,
        peer_did: &str,
        reply_wait_ms: &Option<u64>,
        timeout_secs: u64,
        invocation: &ProviderInvocation,
        request: serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        let public_key = B::did_key(peer_did).ok_or_else(|| {
            ProviderError::Provider("Carrier provider invocation peer_did is invalid".to_string())
        })?;
        // Runtime owns peer resolution. Without the long-lived Carrier
        // endpoint there is no verified route, so report the peer as
        // unavailable before any provider effect.
        let peer_endpoint = self.endpoint().ok_or_else(|| {
            ProviderError::Unavailable(
                "Carrier peer routing is not available on this Runtime".to_string(),
            )
        })?;
        if public_key == B::endpoint_key(peer_endpoint) {
            return self
                .invoke_loopback_provider(peer_endpoint, invocation, request)
                .await;
        }
        let bounded = bounded_content_fetch(invocation, &request);
        if let Some(endpoints) = self.remembered_ticket_endpoints(&public_key).await {
            let ticket_result = self
                .invoke_ticket_endpoints(
                    endpoints.clone(),
                    Some(peer_did),
                    timeout_secs,
                    *reply_wait_ms,
                    invocation,
                    request.clone(),
                )
                .await;
            let undialable = matches!(&ticket_result, Err(ProviderError::Unavailable(_)))
                || (bounded
                    && matches!(&ticket_result, Err(ProviderError::Io(err)) if err.kind() == std::io::ErrorKind::ConnectionAborted));
            if !undialable {
                return ticket_result;
            }
            // A remembered address can outlive its holder. Remove it
            // from the address lookup before resolving the plain key.
            self.forget_peer_ticket(public_key, &endpoints).await;
        }
        let mut dialled_again = false;
        loop {
            let client = match self
                .connected_client(peer_endpoint, B::Addr::from(public_key), timeout_secs)
                .await
            {
                Ok(client) => client,
                Err(err) => {
                    // Keep the cause. A message that will not send is
                    // hard enough to diagnose without the Runtime
                    // throwing away the reason on its way out.
                    tracing::debug!(
                        peer = %peer_did,
                        error = %err,
                        "Carrier peer connect failed"
                    );
                    // The reason names a relay whose system DNS failed;
                    // otherwise it is the plain no-route answer. A bounded
                    // Content read keeps its retryable typed I/O error.
                    let reason = self.no_route_reason(peer_endpoint).await;
                    return Err(if bounded {
                        ProviderError::Io(std::io::Error::new(
                            std::io::ErrorKind::ConnectionAborted,
                            reason,
                        ))
                    } else {
                        ProviderError::Unavailable(reason.to_string())
                    });
                }
            };
            // A bounded Content read carries no effect, so a silent peer
            // gets the same budget as the connect, as on ticket routes.
            let invoke = peer_wire::exchange::<B>(&client, invocation, request.clone());
            let result = if bounded {
                let wait =
                    reply_wait_ms.map_or(std::time::Duration::from_secs(timeout_secs), |wait_ms| {
                        std::time::Duration::from_secs(timeout_secs)
                            .min(std::time::Duration::from_millis(wait_ms))
                    });
                match tokio::time::timeout(wait, invoke).await {
                    Ok(result) => result,
                    Err(_) => {
                        self.forget_peer(public_key).await;
                        return Err(ProviderError::Io(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "Carrier provider answer wait passed",
                        )));
                    }
                }
            } else if let Some(wait_ms) = reply_wait_ms {
                // The caller bounded its wait: dropping the call closes the stream.
                match tokio::time::timeout(std::time::Duration::from_millis(*wait_ms), invoke).await
                {
                    Ok(result) => result,
                    Err(_) => {
                        self.forget_peer(public_key).await;
                        return Err(ProviderError::Io(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "Carrier provider answer wait passed",
                        )));
                    }
                }
            } else {
                invoke.await
            };
            return match result {
                Ok(response) => Ok(response),
                Err(err) if !bounded && err.is::<CarrierNothingSent>() => {
                    self.clients().forget_client(public_key, &client).await;
                    // As on a ticket route, one fresh connection.
                    if !std::mem::replace(&mut dialled_again, true) {
                        continue;
                    }
                    let reason = self.no_route_reason(peer_endpoint).await;
                    Err(ProviderError::Unavailable(reason.to_string()))
                }
                Err(err) => {
                    self.forget_peer(public_key).await;
                    tracing::debug!(
                        peer = %peer_did,
                        error = %err,
                        "Carrier peer invocation failed"
                    );
                    // Only the peer's fixed decision token or the transit
                    // marker travels on; never its free text.
                    let cause = match err.downcast_ref::<CarrierProviderDecision>() {
                        Some(decision) => decision.code,
                        None if err.downcast_ref::<CarrierTransportFailure>().is_some() => {
                            if bounded {
                                return Err(ProviderError::Io(std::io::Error::new(
                                    std::io::ErrorKind::ConnectionReset,
                                    "Carrier peer stream failed in transit",
                                )));
                            }
                            PEER_ROUTE_IN_TRANSIT
                        }
                        None => "failed",
                    };
                    Err(peer_route_failed(cause))
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};

    #[derive(Clone, Copy)]
    enum Answer {
        Silent,
        Oversized,
        Refused,
        /// A reply that says ok and holds no result.
        Empty,
        /// What a Home answers that does not know the call.
        UnknownCall,
        /// The reply came and could not be read here.
        Unreadable,
        /// A Home before 3.0: no file stream, and a whole file as one reply.
        BeforeFileStream,
        /// No stream opens on any connection.
        NeverOpens,
        DropStream {
            reset: bool,
        },
        Success,
    }

    struct Peer {
        answer: Answer,
        requests: AtomicUsize,
        dials: AtomicUsize,
    }

    // The fixture accepts complete wire request lines. Keeping the other end
    // of the reply stream here makes Silent wait until the route cuts it.
    struct RequestStream {
        bytes: Vec<u8>,
        peer: Arc<Peer>,
        reply: Option<DuplexStream>,
    }

    enum ReplyStream {
        Stream(DuplexStream),
        Reset,
        Unreadable,
    }

    impl AsyncRead for ReplyStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            match &mut *self {
                Self::Stream(stream) => Pin::new(stream).poll_read(cx, buf),
                Self::Reset => Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "fixture post-connect reset",
                ))),
                Self::Unreadable => {
                    Poll::Ready(Err(std::io::Error::other("no room for the reply")))
                }
            }
        }
    }

    impl AsyncWrite for RequestStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.bytes.extend_from_slice(bytes);
            Poll::Ready(Ok(bytes.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            if matches!(self.peer.answer, Answer::BeforeFileStream) {
                if let Some(mut reply) = self.reply.take() {
                    let line = b"{\"ok\":false,\"error\":\"unknown op\"}\n";
                    assert!(Pin::new(&mut reply).poll_write(cx, line).is_ready());
                }
            }
            Poll::Ready(Ok(()))
        }
    }

    #[derive(Clone, PartialEq)]
    struct Address {
        key: u8,
        reachable: bool,
        path: usize,
    }

    impl From<u8> for Address {
        fn from(key: u8) -> Self {
            Self {
                key,
                reachable: true,
                path: 0,
            }
        }
    }

    impl PeerAddressBook<u8, Address> for () {
        fn forget_addrs(&self, _: u8) {}
        fn remember_addrs(&self, _: u8, _: &[Address]) {}
    }

    struct Client {
        peer: Arc<Peer>,
        /// The other side has closed it. `seen` when this side knows.
        closed: bool,
        seen: bool,
    }

    struct Backend {
        peer: Arc<Peer>,
        registry: Weak<ProviderRegistry>,
        clients: PeerClientCache<u8, Client>,
        routes: Mutex<BTreeMap<u8, RememberedPeerTicket<Address>>>,
    }

    #[async_trait::async_trait]
    impl CarrierPeerRoute for Backend {
        type Endpoint = Arc<Peer>;
        type Key = u8;
        type Addr = Address;
        type Book = ();
        type Client = Client;
        type Send = RequestStream;
        type Recv = ReplyStream;

        fn did_key(did: &str) -> Option<u8> {
            (did == "holder").then_some(1)
        }
        fn ticket_addrs(_: &str) -> Vec<Address> {
            vec![Address::from(1); 2]
        }
        fn addr_key(addr: &Address) -> u8 {
            addr.key
        }
        fn endpoint_key(_: &Arc<Peer>) -> u8 {
            0
        }
        fn observation(_: &Arc<Peer>) -> Result<CarrierTransportObservation> {
            Ok(CarrierTransportObservation {
                sending_runtime_did: String::new(),
                did_messages: None,
            })
        }
        fn endpoint(&self) -> Option<&Arc<Peer>> {
            Some(&self.peer)
        }
        fn book(&self) -> Option<&()> {
            Some(&())
        }
        fn registry(&self) -> &Weak<ProviderRegistry> {
            &self.registry
        }
        fn clients(&self) -> &PeerClientCache<u8, Client> {
            &self.clients
        }
        fn routes(&self) -> &Mutex<BTreeMap<u8, RememberedPeerTicket<Address>>> {
            &self.routes
        }
        async fn dial_here(&self, _: u8, _: u64) -> Option<Result<Client>> {
            None
        }
        async fn dial(peer: &Arc<Peer>, addr: Address, _: u64) -> Result<Client> {
            peer.dials.fetch_add(1, Ordering::SeqCst);
            anyhow::ensure!(
                addr.reachable,
                "fixture endpoint {} is unreachable",
                addr.path
            );
            Ok(Client {
                peer: peer.clone(),
                closed: matches!(peer.answer, Answer::NeverOpens),
                seen: false,
            })
        }
        fn client_key(_: &Client) -> [u8; 32] {
            [1; 32]
        }
        fn is_closed(client: &Client) -> bool {
            client.closed && client.seen
        }
        async fn open(client: &Client) -> Result<(RequestStream, ReplyStream)> {
            if client.closed {
                return Err(anyhow::anyhow!("closed").context(CarrierNothingSent));
            }
            let peer = &client.peer;
            let limit = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES as usize;
            let (mut reply, recv) = tokio::io::duplex(limit + 1);
            match peer.answer {
                Answer::Silent
                | Answer::DropStream { .. }
                | Answer::Unreadable
                | Answer::BeforeFileStream
                | Answer::NeverOpens => {}
                Answer::Empty => reply.write_all(b"{\"ok\":true}\n").await?,
                Answer::UnknownCall => {
                    reply
                        .write_all(b"{\"ok\":false,\"code\":\"provider_error\",\"error\":\"x\"}\n")
                        .await?
                }
                Answer::Oversized => reply.write_all(&vec![b'x'; limit + 1]).await?,
                Answer::Refused => {
                    reply
                        .write_all(b"{\"ok\":false,\"error\":\"refused\"}\n")
                        .await?
                }
                Answer::Success => {
                    reply
                        .write_all(b"{\"ok\":true,\"result\":{\"status\":\"ok\"}}\n")
                        .await?
                }
            }
            Ok((
                RequestStream {
                    bytes: Vec::new(),
                    peer: peer.clone(),
                    reply: Some(reply),
                },
                if matches!(peer.answer, Answer::DropStream { reset: true }) {
                    ReplyStream::Reset
                } else if matches!(peer.answer, Answer::Unreadable) {
                    ReplyStream::Unreadable
                } else {
                    ReplyStream::Stream(recv)
                },
            ))
        }
        async fn finish(send: &mut RequestStream) -> Result<()> {
            let request: serde_json::Value = serde_json::from_slice(&send.bytes)?;
            assert_eq!(request["op"], "provider_invoke");
            assert!([
                "content",
                DIRECT_MESSAGE_PROVIDER_SCHEME,
                crate::sealed::call::TARGET
            ]
            .contains(&request["target"].as_str().unwrap()));
            send.peer.requests.fetch_add(1, Ordering::SeqCst);
            // End the reply only after accepting the complete request, so
            // both EOF and reset exercise a post-connect stream failure.
            if matches!(send.peer.answer, Answer::DropStream { .. }) {
                drop(send.reply.take());
            }
            if matches!(send.peer.answer, Answer::BeforeFileStream) {
                let mut reply = send.reply.take().unwrap();
                tokio::spawn(async move {
                    let data = "QUJD".repeat(WHOLE_FILE_BYTES / 3);
                    let line = serde_json::json!({
                        "ok":true,"result":{"status":"ok","data":{"data":data}}
                    });
                    reply.write_all(format!("{line}\n").as_bytes()).await
                });
            }
            Ok(())
        }
        fn dialable_addr(&self, addr: Address) -> Address {
            addr
        }
        async fn no_route_reason(&self, _: &Arc<Peer>) -> &'static str {
            "fixture no route"
        }
        fn selected_path_is_relay(_: &Client) -> Option<bool> {
            None
        }
        fn client_peer(_: &Client) -> String {
            "holder".into()
        }
    }

    /// More than one bounded reply can hold.
    const WHOLE_FILE_BYTES: usize = 300_000;

    /// A person on 3.0 opens a file that a contact shares from an earlier
    /// version: the file comes, in the one way that version can send it.
    #[tokio::test]
    async fn a_whole_file_comes_from_a_home_without_the_file_stream() {
        let backend = backend(Answer::BeforeFileStream);
        let client = Backend::dial(&backend.peer, Address::from(1), 1)
            .await
            .unwrap();
        let request = serde_json::json!({
            "op":"fetch","cid":"bafyfixture","local_only":true,"transfer":"bytes",
            "whole_max_bytes":WHOLE_FILE_BYTES
        });
        let invocation = ProviderInvocation {
            source: "home-shared-content".into(),
            target: "content".into(),
            op: "fetch".into(),
            request: request.clone(),
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        };
        let (reply, staged) = fetch_peer_content(async {
            peer_wire::exchange::<Backend>(&client, &invocation, request)
                .await
                .map_err(|error| ProviderError::Provider(format!("{error:#}")))
        })
        .await
        .unwrap();
        assert!(staged.is_none());
        assert_eq!(
            reply["data"]["data"].as_str().unwrap().len(),
            WHOLE_FILE_BYTES / 3 * 4
        );
        assert_eq!(backend.peer.requests.load(Ordering::SeqCst), 1);
    }

    fn backend(answer: Answer) -> Backend {
        Backend {
            peer: Arc::new(Peer {
                answer,
                requests: AtomicUsize::new(0),
                dials: AtomicUsize::new(0),
            }),
            registry: Weak::new(),
            clients: PeerClientCache::default(),
            routes: Mutex::new(BTreeMap::new()),
        }
    }

    async fn invoke(
        backend: &Backend,
        endpoints: Vec<Address>,
        reply_wait_ms: Option<u64>,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        // Exercise the complete remembered-ticket -> peer-DID route, including
        // its plain-key fallback guard, with the production wire exchange.
        Route(backend)
            .remember_ticket_route("holder", "fixture")
            .await
            .unwrap();
        backend.routes.lock().await.get_mut(&1).unwrap().endpoints = endpoints;
        let request = serde_json::json!({
            "op":"fetch", "cid":"bafyfixture", "path":"weights.gguf",
            "bounded_read":true, "local_only":true, "range":{"start":0,"end":3}
        });
        let invocation = ProviderInvocation {
            source: "carrier-availability".into(),
            target: "content".into(),
            op: "fetch".into(),
            request: request.clone(),
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                peer_did: "holder".into(),
                timeout_ms: Some(1_000),
                reply_wait_ms,
            }),
        };
        Route(backend)
            .invoke_peer_did("holder", &reply_wait_ms, 1, &invocation, request)
            .await
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_content_transfer_connected_timeout_asks_holder_once() {
        // None and a longer explicit answer wait exercise the connect-budget
        // timeout arm; a shorter wait exercises the caller's answer deadline.
        for endpoint_count in [1, 2, 8] {
            for reply_wait in [None, Some(1_500), Some(500)] {
                let backend = backend(Answer::Silent);
                let started = tokio::time::Instant::now();
                let error = invoke(
                    &backend,
                    (0..endpoint_count)
                        .map(|path| Address {
                            path,
                            ..Address::from(1)
                        })
                        .collect(),
                    reply_wait,
                )
                .await
                .unwrap_err();
                assert!(
                    matches!(error, ProviderError::Io(ref io)
                    if io.kind() == std::io::ErrorKind::TimedOut),
                    "{error:?}"
                );
                assert_eq!(
                    backend.peer.requests.load(Ordering::SeqCst),
                    1,
                    "one connected holder attempt, regardless of ticket endpoint count"
                );
                assert_eq!(
                    started.elapsed(),
                    Duration::from_millis(reply_wait.unwrap_or(1_000).min(1_000))
                );
                assert!(backend.clients.len().await == 0);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_content_transfer_bad_answer_asks_holder_once() {
        for answer in [Answer::Oversized, Answer::Refused] {
            for endpoint_count in [1, 2, 8] {
                let backend = backend(answer);
                let error = invoke(
                    &backend,
                    (0..endpoint_count)
                        .map(|path| Address {
                            path,
                            ..Address::from(1)
                        })
                        .collect(),
                    None,
                )
                .await
                .unwrap_err();
                assert!(matches!(error, ProviderError::Provider(_)), "{error:?}");
                assert_eq!(
                    backend.peer.requests.load(Ordering::SeqCst),
                    1,
                    "a permanent answer ends this holder attempt"
                );
                assert!(backend.clients.len().await == 0);
            }
        }
    }

    async fn assert_dropped_stream_asks_holder_once(reset: bool) {
        for endpoint_count in [1, 2, 8] {
            let backend = backend(Answer::DropStream { reset });
            let error = invoke(
                &backend,
                (0..endpoint_count)
                    .map(|path| Address {
                        path,
                        ..Address::from(1)
                    })
                    .collect(),
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(error, ProviderError::Io(ref io)
                    if io.kind() == std::io::ErrorKind::ConnectionReset),
                "reset={reset}, endpoints={endpoint_count}: {error:?}"
            );
            assert_eq!(backend.peer.requests.load(Ordering::SeqCst), 1);
            assert!(backend.clients.len().await == 0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_content_transfer_clean_drop_asks_holder_once() {
        assert_dropped_stream_asks_holder_once(false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_content_transfer_reset_asks_holder_once() {
        assert_dropped_stream_asks_holder_once(true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_content_transfer_connect_failure_keeps_route_recovery() {
        for endpoints in [
            vec![
                Address {
                    key: 1,
                    reachable: false,
                    path: 0,
                },
                Address::from(1),
            ],
            vec![
                Address {
                    key: 1,
                    reachable: false,
                    path: 0
                };
                2
            ],
        ] {
            let expected_dials =
                endpoints.len() + usize::from(endpoints.iter().all(|a| !a.reachable));
            let backend = backend(Answer::Success);
            let response = invoke(&backend, endpoints, None).await.unwrap();
            assert_eq!(response["status"], "ok");
            assert_eq!(backend.peer.requests.load(Ordering::SeqCst), 1);
            assert_eq!(backend.peer.dials.load(Ordering::SeqCst), expected_dials);
        }
    }
    async fn send_message(
        backend: &Backend,
        endpoints: Vec<Address>,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        send_message_with(backend, endpoints, DIRECT_MESSAGE_PROVIDER_SCHEME).await
    }

    async fn send_message_with(
        backend: &Backend,
        endpoints: Vec<Address>,
        target: &str,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        // Without an address the route goes by the plain key.
        if !endpoints.is_empty() {
            Route(backend)
                .remember_ticket_route("holder", "fixture")
                .await
                .unwrap();
            backend.routes.lock().await.get_mut(&1).unwrap().endpoints = endpoints;
        }
        let request = serde_json::json!({"op": APP_DELIVER_OP, "message_id": "m-1"});
        let reply_wait_ms = Some(500);
        let invocation = ProviderInvocation {
            source: target.into(),
            target: target.into(),
            op: APP_DELIVER_OP.into(),
            request: request.clone(),
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                peer_did: "holder".into(),
                timeout_ms: Some(1_000),
                reply_wait_ms,
            }),
        };
        Route(backend)
            .invoke_peer_did("holder", &reply_wait_ms, 1, &invocation, request)
            .await
    }

    /// A connection from before the peer restarted or slept. The message goes
    /// out on a fresh one, whether this side saw the old one close or not.
    #[tokio::test(start_paused = true)]
    async fn an_apps_message_leaves_on_a_fresh_connection_when_the_old_one_is_closed() {
        use crate::collaboration_direct_messages::app_inbox::outcome_of_delivery;
        for seen in [true, false] {
            for endpoints in [0, 1, 3] {
                let backend = backend(Answer::Success);
                let old = Client {
                    peer: backend.peer.clone(),
                    closed: true,
                    seen,
                };
                backend.clients.keep_for_test(1, old).await;
                let endpoints = (0..endpoints).map(|_| Address::from(1)).collect();
                let result = send_message(&backend, endpoints).await;
                assert_eq!(outcome_of_delivery(&result), Ok(()), "{result:?}");
                assert_eq!(backend.peer.requests.load(Ordering::SeqCst), 1);
                assert_eq!(backend.peer.dials.load(Ordering::SeqCst), 1);
            }
        }
    }

    /// An app's message goes to one address that takes it, however many the
    /// ticket has. What the route then says becomes what the app hears.
    #[tokio::test(start_paused = true)]
    async fn an_apps_message_is_delivered_at_most_once_and_says_what_became_of_it() {
        use crate::collaboration_direct_messages::app_inbox::{
            outcome_of_delivery, NOT_ACCEPTED, NO_ANSWER, UNREACHABLE,
        };
        for (answer, expected) in [
            (Answer::Success, Ok(())),
            (Answer::UnknownCall, Err(NOT_ACCEPTED)),
            (Answer::Silent, Err(NO_ANSWER)),
            (Answer::DropStream { reset: false }, Err(NO_ANSWER)),
            (Answer::DropStream { reset: true }, Err(NO_ANSWER)),
            // These came back, and nobody can say what they mean.
            (Answer::Unreadable, Err(NO_ANSWER)),
            (Answer::Oversized, Err(NO_ANSWER)),
            (Answer::Refused, Err(NO_ANSWER)),
            (Answer::Empty, Err(NO_ANSWER)),
            (Answer::NeverOpens, Err(UNREACHABLE)),
        ] {
            for (addresses, reachable_from) in [(0, 0), (4, 0), (4, 1)] {
                // Sealed for a person, it is still a message.
                for target in [DIRECT_MESSAGE_PROVIDER_SCHEME, crate::sealed::call::TARGET] {
                    let backend = backend(answer);
                    let endpoints = (0..addresses)
                        .map(|path| Address {
                            key: 1,
                            reachable: path >= reachable_from,
                            path,
                        })
                        .collect();
                    let result = send_message_with(&backend, endpoints, target).await;
                    assert_eq!(outcome_of_delivery(&result), expected, "{result:?}");
                    let requests = usize::from(expected != Err(UNREACHABLE));
                    assert_eq!(backend.peer.requests.load(Ordering::SeqCst), requests);
                }
            }
        }
    }
}
