//! Ping setup and exchange share the design's establishment-relative budget.
use super::*;
use libp2p::{
    core::{transport::PortUse, Endpoint as Direction},
    ping,
    swarm::{
        handler::{ConnectionEvent, DialUpgradeError},
        ConnectionDenied, ConnectionHandler, ConnectionHandlerEvent, ConnectionId, FromSwarm,
        NetworkBehaviour, StreamUpgradeError, SubstreamProtocol, THandler, THandlerInEvent,
        THandlerOutEvent, ToSwarm,
    },
    Multiaddr, PeerId,
};
use std::{
    future::Future,
    pin::Pin,
    task::{Context as TaskContext, Poll},
};
use tokio::time::{Instant, Sleep};
pub(super) const PING_INTERVAL: Duration =
    Duration::from_millis(if cfg!(test) { 150 } else { 1500 });
pub(super) const PING_TIMEOUT: Duration =
    Duration::from_millis(if cfg!(test) { 100 } else { 1000 });
pub(super) const PING_OPEN_WAIT: Duration =
    Duration::from_millis(if cfg!(test) { 100 } else { 1000 });

pub(super) struct BoundedPingHandler<H> {
    inner: H,
    setup: Option<Pin<Box<Sleep>>>,
    /// After one setup failure, wait out the ping interval before the inner handler may retry.
    resume: Option<Pin<Box<Sleep>>>,
    reported: bool,
    /// The wrapper already reported the setup miss used to unblock the inner handler.
    recovering: bool,
}
impl<H> BoundedPingHandler<H> {
    fn new(inner: H) -> Self {
        Self {
            inner,
            setup: None,
            resume: None,
            reported: false,
            recovering: false,
        }
    }
    fn expire(&mut self) {
        self.setup = None;
        if self.resume.is_none() {
            self.resume = Some(Box::pin(tokio::time::sleep(PING_INTERVAL)));
            self.reported = false;
        }
    }
    fn expired(&self) -> bool {
        self.setup
            .as_ref()
            .is_some_and(|timer| Instant::now() >= timer.deadline())
    }
}
impl<H> ConnectionHandler for BoundedPingHandler<H>
where
    H: ConnectionHandler<ToBehaviour = std::result::Result<Duration, ping::Failure>>,
    H::OutboundOpenInfo: Default,
{
    type FromBehaviour = H::FromBehaviour;
    type ToBehaviour = H::ToBehaviour;
    type InboundProtocol = H::InboundProtocol;
    type OutboundProtocol = H::OutboundProtocol;
    type InboundOpenInfo = H::InboundOpenInfo;
    type OutboundOpenInfo = H::OutboundOpenInfo;
    fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol, Self::InboundOpenInfo> {
        self.inner.listen_protocol()
    }
    fn connection_keep_alive(&self) -> bool {
        self.inner.connection_keep_alive()
    }
    fn on_behaviour_event(&mut self, event: Self::FromBehaviour) {
        self.inner.on_behaviour_event(event);
    }
    fn poll_close(&mut self, cx: &mut TaskContext<'_>) -> Poll<Option<Self::ToBehaviour>> {
        self.inner.poll_close(cx)
    }
    fn poll(
        &mut self,
        cx: &mut TaskContext<'_>,
    ) -> Poll<
        ConnectionHandlerEvent<Self::OutboundProtocol, Self::OutboundOpenInfo, Self::ToBehaviour>,
    > {
        if self
            .setup
            .as_mut()
            .is_some_and(|timer| timer.as_mut().poll(cx).is_ready())
        {
            self.expire();
        }
        let resume_ready = self
            .resume
            .as_mut()
            .is_some_and(|timer| timer.as_mut().poll(cx).is_ready());
        if resume_ready {
            self.resume = None;
            self.reported = false;
            self.recovering = true;
            // The inner handler is stuck in OpenStream until it sees this upgrade error.
            // Deliver it after the interval so the next attempt is not immediate.
            self.inner
                .on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
                    info: H::OutboundOpenInfo::default(),
                    error: StreamUpgradeError::Timeout,
                }));
        } else if self.resume.is_some() {
            if self.reported {
                return Poll::Pending;
            }
            self.reported = true;
            return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(
                ping::Failure::Other {
                    error: Box::new(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Carrier ping stream open deadline",
                    )),
                },
            )));
        }
        loop {
            match self.inner.poll(cx) {
                Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { protocol }) => {
                    self.recovering = false;
                    self.setup = Some(Box::pin(tokio::time::sleep(PING_OPEN_WAIT)));
                    // Register immediately; the inner handler may await Swarm forever.
                    if let Some(timer) = self.setup.as_mut() {
                        let _ = timer.as_mut().poll(cx);
                    }
                    return Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                        protocol: protocol.with_timeout(PING_OPEN_WAIT),
                    });
                }
                Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(_))) if self.recovering => {
                    // This is the synthetic upgrade error, already counted at setup expiry.
                    self.recovering = false;
                }
                other => return other,
            }
        }
    }
    fn on_connection_event(
        &mut self,
        event: ConnectionEvent<
            Self::InboundProtocol,
            Self::OutboundProtocol,
            Self::InboundOpenInfo,
            Self::OutboundOpenInfo,
        >,
    ) {
        if self.resume.is_some() {
            return;
        }
        if self.expired()
            || matches!(&event, ConnectionEvent::DialUpgradeError(e) if matches!(e.error, StreamUpgradeError::Timeout))
        {
            self.expire();
            return;
        }
        if matches!(
            &event,
            ConnectionEvent::FullyNegotiatedOutbound(_) | ConnectionEvent::DialUpgradeError(_)
        ) {
            self.setup = None;
        }
        self.inner.on_connection_event(event);
    }
}

pub(super) struct BoundedPing(ping::Behaviour);
impl BoundedPing {
    pub fn new() -> Self {
        Self(ping::Behaviour::new(
            ping::Config::new()
                .with_interval(PING_INTERVAL)
                .with_timeout(PING_TIMEOUT),
        ))
    }
}
impl NetworkBehaviour for BoundedPing {
    type ConnectionHandler = BoundedPingHandler<THandler<ping::Behaviour>>;
    type ToSwarm = ping::Event;
    fn handle_pending_inbound_connection(
        &mut self,
        conn: ConnectionId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<(), ConnectionDenied> {
        self.0
            .handle_pending_inbound_connection(conn, local, remote)
    }
    fn handle_pending_outbound_connection(
        &mut self,
        conn: ConnectionId,
        peer: Option<PeerId>,
        addrs: &[Multiaddr],
        direction: Direction,
    ) -> Result<Vec<Multiaddr>, ConnectionDenied> {
        self.0
            .handle_pending_outbound_connection(conn, peer, addrs, direction)
    }
    fn handle_established_inbound_connection(
        &mut self,
        conn: ConnectionId,
        peer: PeerId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        self.0
            .handle_established_inbound_connection(conn, peer, local, remote)
            .map(BoundedPingHandler::new)
    }
    fn handle_established_outbound_connection(
        &mut self,
        conn: ConnectionId,
        peer: PeerId,
        addr: &Multiaddr,
        direction: Direction,
        port: PortUse,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        self.0
            .handle_established_outbound_connection(conn, peer, addr, direction, port)
            .map(BoundedPingHandler::new)
    }
    fn on_swarm_event(&mut self, event: FromSwarm) {
        self.0.on_swarm_event(event);
    }
    fn on_connection_handler_event(
        &mut self,
        peer: PeerId,
        conn: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        self.0.on_connection_handler_event(peer, conn, event);
    }
    fn poll(
        &mut self,
        cx: &mut TaskContext<'_>,
    ) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
        self.0.poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libp2p::futures::{future::poll_fn, task::noop_waker_ref};
    use libp2p::{
        core::upgrade::ReadyUpgrade,
        swarm::{handler::DialUpgradeError, StreamProtocol},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Inner {
        open: bool,
        forwarded: Arc<AtomicUsize>,
    }
    impl ConnectionHandler for Inner {
        type FromBehaviour = ();
        type ToBehaviour = std::result::Result<Duration, ping::Failure>;
        type InboundProtocol = ReadyUpgrade<StreamProtocol>;
        type OutboundProtocol = ReadyUpgrade<StreamProtocol>;
        type InboundOpenInfo = ();
        type OutboundOpenInfo = ();
        fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol, ()> {
            SubstreamProtocol::new(
                ReadyUpgrade::new(StreamProtocol::new("/ipfs/ping/1.0.0")),
                (),
            )
        }
        fn on_behaviour_event(&mut self, _: ()) {}
        fn poll(
            &mut self,
            _: &mut TaskContext<'_>,
        ) -> Poll<ConnectionHandlerEvent<Self::OutboundProtocol, (), Self::ToBehaviour>> {
            if std::mem::take(&mut self.open) {
                Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                    protocol: self.listen_protocol(),
                })
            } else {
                Poll::Pending
            }
        }
        fn on_connection_event(
            &mut self,
            event: ConnectionEvent<Self::InboundProtocol, Self::OutboundProtocol>,
        ) {
            if matches!(event, ConnectionEvent::DialUpgradeError(_)) {
                self.forwarded.fetch_add(1, Ordering::SeqCst);
                self.open = true;
            }
        }
    }
    #[tokio::test(start_paused = true)]
    async fn setup_deadline_and_swarm_timeout_race_report_once_with_zero_retries() {
        for swarm_first in [true, false] {
            let forwarded = Arc::new(AtomicUsize::new(0));
            let mut handler = BoundedPingHandler::new(Inner {
                open: true,
                forwarded: forwarded.clone(),
            });
            let event = poll_fn(|cx| handler.poll(cx)).await;
            let ConnectionHandlerEvent::OutboundSubstreamRequest { protocol } = event else {
                panic!("ping setup request");
            };
            assert_eq!(*protocol.timeout(), PING_OPEN_WAIT);
            if swarm_first {
                handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
                    info: (),
                    error: StreamUpgradeError::Timeout,
                }));
            } else {
                tokio::time::advance(PING_OPEN_WAIT).await;
            }
            assert!(matches!(
                poll_fn(|cx| handler.poll(cx)).await,
                ConnectionHandlerEvent::NotifyBehaviour(Err(_))
            ));
            handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
                info: (),
                error: StreamUpgradeError::Timeout,
            }));
            let mut cx = TaskContext::from_waker(noop_waker_ref());
            assert!(handler.poll(&mut cx).is_pending());
            assert_eq!(forwarded.load(Ordering::SeqCst), 0);
        }
    }
    #[tokio::test(start_paused = true)]
    async fn setup_timeout_allows_another_attempt_after_the_interval() {
        let forwarded = Arc::new(AtomicUsize::new(0));
        let mut handler = BoundedPingHandler::new(Inner {
            open: true,
            forwarded: forwarded.clone(),
        });
        let requested = poll_fn(|cx| handler.poll(cx)).await;
        assert!(matches!(
            requested,
            ConnectionHandlerEvent::OutboundSubstreamRequest { .. }
        ));
        tokio::time::advance(PING_OPEN_WAIT).await;
        assert!(matches!(
            poll_fn(|cx| handler.poll(cx)).await,
            ConnectionHandlerEvent::NotifyBehaviour(Err(_))
        ));
        let mut cx = TaskContext::from_waker(noop_waker_ref());
        assert!(handler.poll(&mut cx).is_pending());
        assert_eq!(forwarded.load(Ordering::SeqCst), 0);
        tokio::time::advance(PING_INTERVAL).await;
        assert!(matches!(
            handler.poll(&mut cx),
            Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { .. })
        ));
        assert_eq!(forwarded.load(Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn real_ping_handler_reports_each_setup_timeout_once_and_retries() {
        let mut behaviour = BoundedPing::new();
        let mut seed = [121; 32];
        let peer = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id();
        let mut handler = behaviour
            .handle_established_outbound_connection(
                ConnectionId::new_unchecked(702),
                peer,
                &"/ip4/127.0.0.1/tcp/12345".parse().unwrap(),
                Direction::Dialer,
                PortUse::Reuse,
            )
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(1), poll_fn(|cx| handler.poll(cx)))
            .await
            .unwrap();
        assert!(matches!(
            event,
            ConnectionHandlerEvent::OutboundSubstreamRequest { .. }
        ));
        // The second cycle also covers the inner handler's first-failure grace.
        for swarm_first in [false, true] {
            if swarm_first {
                handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
                    info: (),
                    error: StreamUpgradeError::Timeout,
                }));
            } else {
                tokio::time::sleep(PING_OPEN_WAIT).await;
            }
            let mut errors = 0;
            let event = poll_fn(|cx| handler.poll(cx)).await;
            if matches!(event, ConnectionHandlerEvent::NotifyBehaviour(Err(_))) {
                errors += 1;
            } else {
                panic!("setup timeout must report a failure");
            }
            // The Swarm can deliver the same timeout after the wrapper's timer.
            handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
                info: (),
                error: StreamUpgradeError::Timeout,
            }));
            let mut cx = TaskContext::from_waker(noop_waker_ref());
            assert!(
                handler.poll(&mut cx).is_pending(),
                "retry must wait for the interval"
            );
            tokio::time::sleep(PING_INTERVAL).await;
            tokio::time::timeout(
                Duration::from_secs(1),
                poll_fn(|cx| loop {
                    match handler.poll(cx) {
                        Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(_))) => errors += 1,
                        Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                            protocol,
                        }) => {
                            assert_eq!(*protocol.timeout(), PING_OPEN_WAIT);
                            return Poll::Ready(());
                        }
                        Poll::Ready(_) => panic!("unexpected ping event"),
                        Poll::Pending => return Poll::Pending,
                    }
                }),
            )
            .await
            .expect("real ping handler must request the next substream");
            assert_eq!(errors, 1, "one setup miss must produce exactly one error");
            assert!(handler.poll(&mut cx).is_pending(), "only one retry request");
        }
    }
    #[test]
    fn establishment_relative_composed_ping_budget_precedes_inbound_idle_deadline() {
        assert_eq!(
            PING_OPEN_WAIT * 2 + PING_TIMEOUT * 3 + PING_INTERVAL * 2,
            Duration::from_millis(800)
        );
        assert!(PING_OPEN_WAIT * 2 + PING_TIMEOUT * 3 + PING_INTERVAL * 2 < CARRIER_PEER_LINE_WAIT);
        let old_timeout = Duration::from_millis(200);
        assert!(PING_OPEN_WAIT * 2 + old_timeout * 3 + PING_INTERVAL * 2 > CARRIER_PEER_LINE_WAIT);
    }
}
