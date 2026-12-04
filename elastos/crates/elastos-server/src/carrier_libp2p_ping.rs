//! Ping setup and exchange share the design's establishment-relative budget.
use super::*;
use libp2p::{
    core::{transport::PortUse, Endpoint as Direction},
    ping,
    swarm::{
        handler::{
            ConnectionEvent, DialUpgradeError, FullyNegotiatedOutbound, OutboundUpgradeSend,
        },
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

/// The one outbound ping Swarm may have open. A completion stays here until the
/// resume interval ends, so a later timeout cannot be confused with the next open.
enum Outbound<OP, OOI>
where
    OP: OutboundUpgradeSend,
{
    Idle,
    Open,
    HeldNegotiated(FullyNegotiatedOutbound<OP, OOI>),
    HeldFailed(DialUpgradeError<OOI, OP>),
}
pub(super) struct BoundedPingHandler<H>
where
    H: ConnectionHandler,
{
    inner: H,
    setup: Option<Pin<Box<Sleep>>>,
    /// After one setup failure, wait out the ping interval before the inner handler may retry.
    resume: Option<Pin<Box<Sleep>>>,
    reported: bool,
    /// The wrapper already reported the setup miss used to unblock the inner handler.
    recovering: bool,
    outbound: Outbound<H::OutboundProtocol, H::OutboundOpenInfo>,
}
impl<H> BoundedPingHandler<H>
where
    H: ConnectionHandler,
{
    fn new(inner: H) -> Self {
        Self {
            inner,
            setup: None,
            resume: None,
            reported: false,
            recovering: false,
            outbound: Outbound::Idle,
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
        if self
            .resume
            .as_mut()
            .is_some_and(|timer| timer.as_mut().poll(cx).is_ready())
        {
            if !self.reported {
                return self.report_setup_timeout();
            }
            self.resume = None;
            self.forward_held();
        }
        let inbound = self.poll_inner(cx);
        if self.resume.is_none() {
            return inbound;
        }
        if let Poll::Ready(event) = inbound {
            return Poll::Ready(event);
        }
        if self.reported {
            return Poll::Pending;
        }
        self.report_setup_timeout()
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
        if !event.is_outbound() {
            self.inner.on_connection_event(event);
            return;
        }
        self.on_outbound_completion(event);
    }
}
impl<H> BoundedPingHandler<H>
where
    H: ConnectionHandler<ToBehaviour = std::result::Result<Duration, ping::Failure>>,
{
    fn report_setup_timeout(
        &mut self,
    ) -> Poll<ConnectionHandlerEvent<H::OutboundProtocol, H::OutboundOpenInfo, H::ToBehaviour>>
    {
        self.reported = true;
        Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(
            ping::Failure::Other {
                error: Box::new(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Carrier ping stream open deadline",
                )),
            },
        )))
    }
    fn forward_held(&mut self) {
        match std::mem::replace(&mut self.outbound, Outbound::Idle) {
            Outbound::HeldNegotiated(negotiated) => {
                self.recovering = false;
                self.inner
                    .on_connection_event(ConnectionEvent::FullyNegotiatedOutbound(negotiated));
            }
            Outbound::HeldFailed(error) => {
                self.recovering =
                    self.reported && matches!(error.error, StreamUpgradeError::Timeout);
                self.inner
                    .on_connection_event(ConnectionEvent::DialUpgradeError(error));
            }
            outbound => self.outbound = outbound,
        }
    }
    fn on_outbound_completion(
        &mut self,
        event: ConnectionEvent<
            H::InboundProtocol,
            H::OutboundProtocol,
            H::InboundOpenInfo,
            H::OutboundOpenInfo,
        >,
    ) {
        if !matches!(self.outbound, Outbound::Open) {
            return;
        }
        let timed_out = matches!(
            &event,
            ConnectionEvent::DialUpgradeError(error)
                if matches!(error.error, StreamUpgradeError::Timeout)
        );
        let expired = self.expired();
        self.setup = None;
        self.outbound = match event {
            ConnectionEvent::FullyNegotiatedOutbound(negotiated) => {
                Outbound::HeldNegotiated(negotiated)
            }
            ConnectionEvent::DialUpgradeError(error) => Outbound::HeldFailed(error),
            _ => Outbound::Open,
        };
        if self.resume.is_some() {
            return;
        }
        if self.reported {
            self.forward_held();
            return;
        }
        if timed_out || expired {
            self.expire();
            return;
        }
        self.forward_held();
    }
    /// A second outbound ping is dropped while one open is in Swarm or the resume
    /// interval has not finished. The first open is the one that stays in flight.
    fn drop_or_coalesce_outbound_request(&self) -> bool {
        self.resume.is_some() || !matches!(self.outbound, Outbound::Idle)
    }
    fn poll_inner(
        &mut self,
        cx: &mut TaskContext<'_>,
    ) -> Poll<ConnectionHandlerEvent<H::OutboundProtocol, H::OutboundOpenInfo, H::ToBehaviour>>
    {
        loop {
            match self.inner.poll(cx) {
                Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { protocol }) => {
                    if self.drop_or_coalesce_outbound_request() {
                        // The inner handler has already accepted this open. Polling it
                        // again in this turn would spin when it asks for another.
                        return Poll::Pending;
                    }
                    self.recovering = false;
                    self.reported = false;
                    self.outbound = Outbound::Open;
                    self.setup = Some(Box::pin(tokio::time::sleep(PING_OPEN_WAIT)));
                    if let Some(timer) = self.setup.as_mut() {
                        let _ = timer.as_mut().poll(cx);
                    }
                    return Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                        protocol: protocol.with_timeout(PING_OPEN_WAIT),
                    });
                }
                Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(_))) if self.recovering => {
                    // This repeats the setup miss the wrapper already reported.
                    self.recovering = false;
                }
                other => return other,
            }
        }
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
    use libp2p::core::upgrade::{InboundUpgrade, OutboundUpgrade, UpgradeInfo};
    use libp2p::futures::{future::poll_fn, task::noop_waker_ref};
    use libp2p::swarm::handler::FullyNegotiatedInbound;
    use libp2p::{
        core::upgrade::ReadyUpgrade,
        swarm::{handler::DialUpgradeError, StreamProtocol},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Inner {
        open: bool,
        successes: usize,
        failure: bool,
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
            if self.successes > 0 {
                self.successes -= 1;
                return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Ok(Duration::ZERO)));
            }
            if std::mem::take(&mut self.failure) {
                return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(
                    ping::Failure::Timeout,
                )));
            }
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
                self.failure = true;
            }
        }
    }
    struct PingUpgrade;
    impl UpgradeInfo for PingUpgrade {
        type Info = &'static str;
        type InfoIter = std::iter::Once<Self::Info>;
        fn protocol_info(&self) -> Self::InfoIter {
            std::iter::once("/ipfs/ping/1.0.0")
        }
    }
    impl<C> InboundUpgrade<C> for PingUpgrade {
        type Output = ();
        type Error = std::convert::Infallible;
        type Future = std::future::Ready<Result<Self::Output, Self::Error>>;
        fn upgrade_inbound(self, _: C, _: Self::Info) -> Self::Future {
            std::future::ready(Ok(()))
        }
    }
    impl<C> OutboundUpgrade<C> for PingUpgrade {
        type Output = ();
        type Error = std::convert::Infallible;
        type Future = std::future::Ready<Result<Self::Output, Self::Error>>;
        fn upgrade_outbound(self, _: C, _: Self::Info) -> Self::Future {
            std::future::ready(Ok(()))
        }
    }
    struct StallInner {
        answered: Arc<AtomicUsize>,
        attempts: Arc<AtomicUsize>,
        dial_errors: Arc<AtomicUsize>,
        inbound: bool,
    }
    impl ConnectionHandler for StallInner {
        type FromBehaviour = ();
        type ToBehaviour = std::result::Result<Duration, ping::Failure>;
        type InboundProtocol = PingUpgrade;
        type OutboundProtocol = PingUpgrade;
        type InboundOpenInfo = ();
        type OutboundOpenInfo = ();
        fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol, ()> {
            SubstreamProtocol::new(PingUpgrade, ())
        }
        fn on_behaviour_event(&mut self, _: ()) {}
        fn poll(
            &mut self,
            _: &mut TaskContext<'_>,
        ) -> Poll<ConnectionHandlerEvent<Self::OutboundProtocol, (), Self::ToBehaviour>> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if std::mem::take(&mut self.inbound) {
                self.answered.fetch_add(1, Ordering::SeqCst);
            }
            Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                protocol: self.listen_protocol(),
            })
        }
        fn on_connection_event(
            &mut self,
            event: ConnectionEvent<Self::InboundProtocol, Self::OutboundProtocol>,
        ) {
            match event {
                ConnectionEvent::FullyNegotiatedInbound(_) => self.inbound = true,
                ConnectionEvent::DialUpgradeError(_) => {
                    self.dial_errors.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            }
        }
    }
    fn drive_ping<H>(handler: &mut BoundedPingHandler<H>, emitted: &mut usize, errors: &mut usize)
    where
        H: ConnectionHandler<ToBehaviour = std::result::Result<Duration, ping::Failure>>,
    {
        let mut cx = TaskContext::from_waker(noop_waker_ref());
        for _ in 0..8 {
            match handler.poll(&mut cx) {
                Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { .. }) => {
                    *emitted += 1;
                }
                Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(_))) => *errors += 1,
                Poll::Ready(_) => panic!("unexpected ping event"),
                Poll::Pending => return,
            }
        }
        panic!("ping handler did not become pending");
    }
    #[tokio::test(start_paused = true)]
    async fn unreported_setup_timeout_survives_delayed_or_busy_poll() {
        for busy in [false, true] {
            let mut handler = BoundedPingHandler::new(Inner {
                open: true,
                ..Inner::default()
            });
            let mut cx = TaskContext::from_waker(noop_waker_ref());
            assert!(matches!(
                handler.poll(&mut cx),
                Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { .. })
            ));
            handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
                info: (),
                error: StreamUpgradeError::Timeout,
            }));
            if busy {
                handler.inner.successes = 8;
                for _ in 0..8 {
                    assert!(matches!(
                        handler.poll(&mut cx),
                        Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Ok(_)))
                    ));
                }
            }
            assert!(!handler.reported);
            tokio::time::advance(PING_INTERVAL).await;
            if busy {
                handler.inner.successes = 2;
            }
            assert!(
                matches!(
                    handler.poll(&mut cx),
                    Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(_)))
                ),
                "the setup error survives an expired resume timer"
            );
            if busy {
                for _ in 0..2 {
                    assert!(
                        matches!(
                            handler.poll(&mut cx),
                            Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Ok(_)))
                        ),
                        "inbound results remain available after the failure report"
                    );
                }
            }
            let mut requests = 0;
            let mut errors = 1;
            drive_ping(&mut handler, &mut requests, &mut errors);
            assert_eq!(errors, 1, "the forwarded timeout adds no duplicate error");
            assert_eq!(requests, 1, "the completed open retries once");
        }
    }
    #[tokio::test(start_paused = true)]
    async fn setup_deadline_and_swarm_timeout_race_report_once_with_zero_retries() {
        for swarm_first in [true, false] {
            let forwarded = Arc::new(AtomicUsize::new(0));
            let mut handler = BoundedPingHandler::new(Inner {
                open: true,
                forwarded: forwarded.clone(),
                ..Inner::default()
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
            ..Inner::default()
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
        handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
            info: (),
            error: StreamUpgradeError::Timeout,
        }));
        handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
            info: (),
            error: StreamUpgradeError::Timeout,
        }));
        assert!(handler.poll(&mut cx).is_pending());
        assert_eq!(forwarded.load(Ordering::SeqCst), 0);
        tokio::time::advance(PING_INTERVAL).await;
        assert!(matches!(
            handler.poll(&mut cx),
            Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { .. })
        ));
        assert_eq!(forwarded.load(Ordering::SeqCst), 1);
        assert!(
            handler.poll(&mut cx).is_pending(),
            "one completed open retries once"
        );
    }
    #[tokio::test(start_paused = true)]
    async fn stalled_open_answers_inbound_pings_and_drops_or_coalesces_extra_outbound_pings() {
        let answered = Arc::new(AtomicUsize::new(0));
        let attempts = Arc::new(AtomicUsize::new(0));
        let dial_errors = Arc::new(AtomicUsize::new(0));
        let mut handler = BoundedPingHandler::new(StallInner {
            answered: answered.clone(),
            attempts: attempts.clone(),
            dial_errors: dial_errors.clone(),
            inbound: false,
        });
        let mut emitted = 0;
        let mut errors = 0;
        drive_ping(&mut handler, &mut emitted, &mut errors);
        assert_eq!(emitted, 1);
        tokio::time::advance(PING_OPEN_WAIT).await;
        drive_ping(&mut handler, &mut emitted, &mut errors);
        assert_eq!(emitted, 1);
        assert_eq!(errors, 1);
        handler.on_connection_event(ConnectionEvent::FullyNegotiatedInbound(
            FullyNegotiatedInbound {
                protocol: (),
                info: (),
            },
        ));
        drive_ping(&mut handler, &mut emitted, &mut errors);
        assert_eq!(answered.load(Ordering::SeqCst), 1);
        for _ in 0..4 {
            tokio::time::advance(PING_INTERVAL).await;
            drive_ping(&mut handler, &mut emitted, &mut errors);
        }
        handler.on_connection_event(ConnectionEvent::FullyNegotiatedInbound(
            FullyNegotiatedInbound {
                protocol: (),
                info: (),
            },
        ));
        drive_ping(&mut handler, &mut emitted, &mut errors);
        assert_eq!(answered.load(Ordering::SeqCst), 2);
        assert_eq!(emitted, 1);
        assert_eq!(errors, 1);
        assert_eq!(dial_errors.load(Ordering::SeqCst), 0);
        assert!(attempts.load(Ordering::SeqCst) > 1);
    }
    #[tokio::test]
    async fn stalled_real_ping_open_drops_or_coalesces_further_outbound_pings() {
        let mut behaviour = BoundedPing::new();
        let mut seed = [122; 32];
        let peer = libp2p::identity::Keypair::ed25519_from_bytes(&mut seed)
            .unwrap()
            .public()
            .to_peer_id();
        let mut handler = behaviour
            .handle_established_outbound_connection(
                ConnectionId::new_unchecked(703),
                peer,
                &"/ip4/127.0.0.1/tcp/12346".parse().unwrap(),
                Direction::Dialer,
                PortUse::Reuse,
            )
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(1), poll_fn(|cx| handler.poll(cx)))
            .await
            .expect("ping setup request");
        assert!(matches!(
            event,
            ConnectionHandlerEvent::OutboundSubstreamRequest { .. }
        ));
        let mut requests = 1;
        let mut errors = 0;
        for _ in 0..3 {
            tokio::time::sleep(PING_OPEN_WAIT + PING_INTERVAL).await;
            drive_ping(&mut handler, &mut requests, &mut errors);
        }
        assert_eq!(requests, 1, "a stalled open keeps one outbound ping");
        assert_eq!(errors, 1, "a stalled open reports the setup miss once");
        handler.on_connection_event(ConnectionEvent::DialUpgradeError(DialUpgradeError {
            info: (),
            error: StreamUpgradeError::Timeout,
        }));
        tokio::time::timeout(
            Duration::from_secs(1),
            poll_fn(|cx| loop {
                match handler.poll(cx) {
                    Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { .. }) => {
                        requests += 1;
                        return Poll::Ready(());
                    }
                    Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(Err(_))) => errors += 1,
                    Poll::Ready(_) => panic!("unexpected ping event"),
                    Poll::Pending => return Poll::Pending,
                }
            }),
        )
        .await
        .expect("the completed open retries once");
        assert_eq!(requests, 2);
        assert_eq!(errors, 1, "the retry does not report the same miss again");
        drive_ping(&mut handler, &mut requests, &mut errors);
        assert_eq!(requests, 2, "the retry stays the one open in flight");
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
