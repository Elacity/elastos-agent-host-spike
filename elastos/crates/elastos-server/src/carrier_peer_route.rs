//! The one peer-DID route rule above every Carrier backend: the remembered
//! ticket cache, the dial order and the error taxonomy. A backend supplies
//! keys, addresses, an address book and stream transport; the wrapper owns policy.

use super::*;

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
    fn clients(&self) -> &Mutex<BTreeMap<Self::Key, Arc<Self::Client>>>;
    fn routes(&self) -> &Mutex<BTreeMap<Self::Key, RememberedPeerTicket<Self::Addr>>>;
    async fn dial(
        endpoint: &Self::Endpoint,
        addr: Self::Addr,
        timeout_secs: u64,
    ) -> Result<Self::Client>;
    type Send: tokio::io::AsyncWrite + Unpin + Send;
    type Recv: tokio::io::AsyncRead + Unpin + Send;
    fn client_key(client: &Self::Client) -> [u8; 32];
    fn client_usable(client: &Self::Client) -> bool;
    async fn transport_failed(client: &Self::Client) -> Result<()>;
    /// Keeps the dialed connection up while the caller waits to open a stream.
    type Guard: Send;
    async fn guard_client(client: &Self::Client) -> Result<Self::Guard>;
    async fn open(client: &Self::Client) -> Result<(Self::Send, Self::Recv)>;
    async fn finish(send: &mut Self::Send) -> Result<()>;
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        tokio::time::timeout_at(deadline, async {
            loop {
                {
                    let mut peers = self.clients().lock().await;
                    if let Some(client) = peers.get(&peer) {
                        if B::client_usable(client) {
                            return Ok(client.clone());
                        }
                        peers.remove(&peer);
                    }
                }
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let seconds = remaining
                    .as_secs()
                    .saturating_add(u64::from(remaining.subsec_nanos() > 0));
                let client = Arc::new(B::dial(peer_endpoint, addr.clone(), seconds).await?);
                {
                    let mut peers = self.clients().lock().await;
                    if let Some(current) = peers.get(&peer) {
                        if B::client_usable(current) {
                            return Ok(current.clone());
                        }
                        peers.remove(&peer);
                    }
                    if B::client_usable(&client) {
                        peers.insert(peer, client.clone());
                        return Ok(client);
                    }
                }
                // A ready but invalidated single-flight result must yield so
                // the absolute acquisition deadline can be polled.
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| {
            anyhow::anyhow!("Carrier connection acquisition deadline")
                .context(CarrierTransportFailure)
        })?
    }

    async fn failed_client(&self, peer: B::Key, client: &Arc<B::Client>) -> Result<()> {
        let acknowledged = B::transport_failed(client.as_ref()).await;
        {
            let mut peers = self.clients().lock().await;
            if peers
                .get(&peer)
                .is_some_and(|cached| Arc::ptr_eq(cached, client))
            {
                peers.remove(&peer);
            }
        }
        acknowledged
    }

    async fn acknowledge_failure(
        &self,
        peer: B::Key,
        client: &Arc<B::Client>,
    ) -> std::result::Result<(), ProviderError> {
        self.failed_client(peer, client).await.map_err(|_| {
            ProviderError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "Carrier transport failure acknowledgement failed",
            ))
        })
    }

    /// An answer deadline closes the connection only after this exchange has a stream.
    async fn note_answer_deadline(
        &self,
        peer: B::Key,
        client: &Arc<B::Client>,
        opened: &std::sync::atomic::AtomicBool,
    ) -> std::result::Result<(), ProviderError> {
        if opened.load(std::sync::atomic::Ordering::Acquire) {
            self.acknowledge_failure(peer, client).await
        } else {
            Ok(())
        }
    }

    pub(super) async fn forget_peer(&self, peer: B::Key) {
        self.clients().lock().await.remove(&peer);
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
        carrier_provider_invoke_result(response).map_err(carrier_loopback_provider_error)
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
        for (index, endpoint) in endpoints.into_iter().enumerate() {
            let peer = B::addr_key(&endpoint);
            match self
                .connected_client(peer_endpoint, endpoint, timeout_secs)
                .await
            {
                Ok(client) => {
                    connected = true;
                    // A later stream failure is different from a ticket that
                    // never connected. Only the latter needs plain-key lookup.
                    transit_kind = transit_kind.map(|_| std::io::ErrorKind::ConnectionReset);
                    let opened = std::sync::atomic::AtomicBool::new(false);
                    let invoke =
                        peer_wire::exchange::<B>(&client, invocation, request.clone(), &opened);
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
                                self.note_answer_deadline(peer, &client, &opened).await?;
                                return Err(ProviderError::Io(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "Carrier provider answer wait passed",
                                )));
                            }
                            Err(_) => {
                                self.note_answer_deadline(peer, &client, &opened).await?;
                                errors.push(format!(
                                    "ticket[{index}] response deadline of {timeout_secs}s passed"
                                ));
                                transit_kind = transit_kind.map(|_| std::io::ErrorKind::TimedOut);
                                continue;
                            }
                        }
                    } else {
                        invoke.await
                    };
                    match result {
                        Ok(response) => return Ok(response),
                        Err(err) => {
                            if err.downcast_ref::<CarrierTransportFailure>().is_some() {
                                self.acknowledge_failure(peer, &client).await?;
                            } else {
                                self.forget_peer(peer).await;
                            }
                            errors.push(carrier_provider_public_invoke_error(index, &err));
                            if err.downcast_ref::<CarrierTransportFailure>().is_none() {
                                transit_kind = None;
                            }
                            // A lost create reply may hide accepted work. A later
                            // endpoint's refusal cannot settle that first attempt.
                            if invocation.target == "model" && invocation.op == "runs_create" {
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
        let message = format!("Carrier provider invocation failed: {}", errors.join(" | "));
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
        let client = self
            .connected_client(peer_endpoint, B::Addr::from(public_key), timeout_secs)
            .await
            .map_err(|err| {
                // Keep the cause. A message that will not send is
                // hard enough to diagnose without the Runtime
                // throwing away the reason on its way out.
                tracing::debug!(
                    peer = %peer_did,
                    error = %err,
                    "Carrier peer connect failed"
                );
                if bounded {
                    ProviderError::Io(std::io::Error::new(
                        std::io::ErrorKind::ConnectionAborted,
                        "no verified Carrier route to the requested peer",
                    ))
                } else {
                    ProviderError::Unavailable(
                        "no verified Carrier route to the requested peer".to_string(),
                    )
                }
            })?;
        // A bounded Content read carries no effect, so a silent peer
        // gets the same budget as the connect, as on ticket routes.
        let opened = std::sync::atomic::AtomicBool::new(false);
        let invoke = peer_wire::exchange::<B>(&client, invocation, request, &opened);
        let result = if bounded {
            let wait =
                reply_wait_ms.map_or(std::time::Duration::from_secs(timeout_secs), |wait_ms| {
                    std::time::Duration::from_secs(timeout_secs)
                        .min(std::time::Duration::from_millis(wait_ms))
                });
            match tokio::time::timeout(wait, invoke).await {
                Ok(result) => result,
                Err(_) => {
                    self.note_answer_deadline(public_key, &client, &opened)
                        .await?;
                    return Err(ProviderError::Io(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Carrier provider answer wait passed",
                    )));
                }
            }
        } else if let Some(wait_ms) = reply_wait_ms {
            // The caller bounded its wait: dropping the call closes the stream.
            match tokio::time::timeout(std::time::Duration::from_millis(*wait_ms), invoke).await {
                Ok(result) => result,
                Err(_) => {
                    self.note_answer_deadline(public_key, &client, &opened)
                        .await?;
                    return Err(ProviderError::Io(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Carrier provider answer wait passed",
                    )));
                }
            }
        } else {
            invoke.await
        };
        match result {
            Ok(response) => Ok(response),
            Err(err) => {
                if err.downcast_ref::<CarrierTransportFailure>().is_some() {
                    self.acknowledge_failure(public_key, &client).await?;
                } else {
                    self.forget_peer(public_key).await;
                }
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
                Err(ProviderError::Provider(format!(
                    "Carrier provider invocation peer_did route failed: {cause}"
                )))
            }
        }
    }
}

#[cfg(test)]
#[path = "carrier_peer_route_tests.rs"]
mod tests;
