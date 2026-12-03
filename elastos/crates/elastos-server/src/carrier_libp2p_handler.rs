//! Connection-targeted substreams. Admission happens before buffers or tasks exist.
use super::*;
use libp2p::futures::{
    future::{ready, Ready},
    task::AtomicWaker,
};
use libp2p::{
    core::{
        transport::PortUse,
        upgrade::{InboundUpgrade, ReadyUpgrade, UpgradeInfo},
        Endpoint as Direction,
    },
    swarm::{
        handler::ConnectionEvent, ConnectionDenied, ConnectionHandler, ConnectionHandlerEvent,
        ConnectionId, FromSwarm, NetworkBehaviour, NotifyHandler, SubstreamProtocol, THandler,
        THandlerInEvent, THandlerOutEvent, ToSwarm,
    },
    Multiaddr, PeerId, StreamProtocol,
};
use std::{
    convert::Infallible,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex as StdMutex,
    },
    task::{Context as TaskContext, Poll},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(super) const REQUEST: StreamProtocol = StreamProtocol::new("/elastos/carrier/1.0.0");
pub(super) const TOPIC: StreamProtocol = StreamProtocol::new("/elastos/carrier/topic/1.0.0");
pub(super) const HOLD: StreamProtocol = StreamProtocol::new("/elastos/carrier/hold/1.0.0");
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StreamClass {
    Request,
    Topic,
}

#[derive(Default)]
pub(super) struct Activity {
    pub count: AtomicUsize,
    pub waker: AtomicWaker,
}

fn arm_poll(waker: &AtomicWaker, cx: &mut TaskContext<'_>) {
    let arm = AtomicWaker::register;
    arm(waker, cx.waker());
}
#[derive(Debug)]
pub(super) struct Open {
    pub id: u64,
    pub protocol: StreamProtocol,
}
#[derive(Debug)]
pub(super) enum HandlerEvent {
    Inbound {
        admitted: Instant,
        stream: libp2p::Stream,
        class: StreamClass,
        permit: OwnedSemaphorePermit,
    },
    Outbound {
        admitted: Instant,
        id: u64,
        result: Result<libp2p::Stream>,
    },
}
#[derive(Clone)]
pub(super) struct InboundProtocols;
impl UpgradeInfo for InboundProtocols {
    type Info = StreamProtocol;
    type InfoIter = std::array::IntoIter<StreamProtocol, 2>;
    fn protocol_info(&self) -> Self::InfoIter {
        // HOLD is not offered. A remote peer cannot pin an inbound slot by
        // opening it. A local authenticated hold does not use this protocol.
        [REQUEST, TOPIC].into_iter()
    }
}
impl InboundUpgrade<libp2p::Stream> for InboundProtocols {
    type Output = (libp2p::Stream, StreamClass);
    type Error = Infallible;
    type Future = Ready<std::result::Result<Self::Output, Self::Error>>;
    fn upgrade_inbound(self, stream: libp2p::Stream, info: StreamProtocol) -> Self::Future {
        let class = if info == TOPIC {
            StreamClass::Topic
        } else {
            StreamClass::Request
        };
        ready(Ok((stream, class)))
    }
}

pub(super) struct Handler {
    activity: Arc<Activity>,
    inbound: Arc<Semaphore>,
    opens: VecDeque<Open>,
    events: VecDeque<HandlerEvent>,
}
impl ConnectionHandler for Handler {
    type FromBehaviour = Open;
    type ToBehaviour = HandlerEvent;
    type InboundProtocol = InboundProtocols;
    type OutboundProtocol = ReadyUpgrade<StreamProtocol>;
    type InboundOpenInfo = ();
    type OutboundOpenInfo = u64;
    fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol, ()> {
        SubstreamProtocol::new(InboundProtocols, ()).with_timeout(CARRIER_PEER_LINE_WAIT)
    }
    fn connection_keep_alive(&self) -> bool {
        self.activity.count.load(Ordering::Acquire) > 0
    }
    fn on_behaviour_event(&mut self, event: Open) {
        self.opens.push_back(event);
    }
    fn poll(
        &mut self,
        cx: &mut TaskContext<'_>,
    ) -> Poll<ConnectionHandlerEvent<Self::OutboundProtocol, u64, HandlerEvent>> {
        arm_poll(&self.activity.waker, cx);
        if let Some(event) = self.events.pop_front() {
            return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(event));
        }
        if let Some(Open { id, protocol }) = self.opens.pop_front() {
            return Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                protocol: SubstreamProtocol::new(ReadyUpgrade::new(protocol), id)
                    .with_timeout(CARRIER_PEER_LINE_WAIT),
            });
        }
        Poll::Pending
    }
    fn on_connection_event(
        &mut self,
        event: ConnectionEvent<Self::InboundProtocol, Self::OutboundProtocol, (), u64>,
    ) {
        match event {
            ConnectionEvent::FullyNegotiatedInbound(event) => {
                if let Ok(permit) = self.inbound.clone().try_acquire_owned() {
                    self.events.push_back(HandlerEvent::Inbound {
                        admitted: Instant::now(),
                        stream: event.protocol.0,
                        class: event.protocol.1,
                        permit,
                    });
                }
            }
            ConnectionEvent::FullyNegotiatedOutbound(event) => {
                self.events.push_back(HandlerEvent::Outbound {
                    admitted: Instant::now(),
                    id: event.info,
                    result: Ok(event.protocol),
                })
            }
            ConnectionEvent::DialUpgradeError(event) => {
                self.events.push_back(HandlerEvent::Outbound {
                    admitted: Instant::now(),
                    id: event.info,
                    result: Err(anyhow::anyhow!(
                        "Carrier stream negotiation failed: {}",
                        event.error
                    )),
                })
            }
            _ => {}
        }
    }
}

pub(super) struct PeerSlots {
    pub inbound: Arc<Semaphore>,
    pub outbound: Arc<Semaphore>,
    pub established: usize,
}
impl Default for PeerSlots {
    fn default() -> Self {
        Self {
            inbound: Arc::new(Semaphore::new(4)),
            outbound: Arc::new(Semaphore::new(4)),
            established: 0,
        }
    }
}
pub(super) type SlotMap = Arc<StdMutex<HashMap<PeerId, PeerSlots>>>;
pub(super) fn prune(slots: &mut HashMap<PeerId, PeerSlots>) {
    slots.retain(|_, s| {
        s.established > 0 || Arc::strong_count(&s.inbound) > 1 || Arc::strong_count(&s.outbound) > 1
    });
}
pub(super) struct CarrierBehaviour {
    pub queue: VecDeque<ToSwarm<(PeerId, ConnectionId, HandlerEvent), Open>>,
    pub slots: SlotMap,
    pub activity: HashMap<ConnectionId, Arc<Activity>>,
    pub expected: HashMap<ConnectionId, Libp2pPeerKey>,
}
impl CarrierBehaviour {
    pub fn new(slots: SlotMap) -> Self {
        Self {
            queue: VecDeque::new(),
            slots,
            activity: HashMap::new(),
            expected: HashMap::new(),
        }
    }
    pub fn open(&mut self, peer: PeerId, conn: ConnectionId, event: Open) {
        self.queue.push_back(ToSwarm::NotifyHandler {
            peer_id: peer,
            handler: NotifyHandler::One(conn),
            event,
        });
    }
    fn handler(&mut self, conn: ConnectionId, peer: PeerId) -> Result<Handler, ConnectionDenied> {
        Libp2pPeerKey::from_peer_id(peer).map_err(ConnectionDenied::new)?;
        let mut slots = self.slots.lock().expect("Carrier stream slots");
        prune(&mut slots);
        let inbound = slots.entry(peer).or_default().inbound.clone();
        let activity = self.activity.entry(conn).or_default().clone();
        Ok(Handler {
            activity,
            inbound,
            opens: VecDeque::new(),
            events: VecDeque::new(),
        })
    }
}
impl NetworkBehaviour for CarrierBehaviour {
    type ConnectionHandler = Handler;
    type ToSwarm = (PeerId, ConnectionId, HandlerEvent);
    fn handle_established_inbound_connection(
        &mut self,
        conn: ConnectionId,
        peer: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        self.handler(conn, peer)
    }
    fn handle_established_outbound_connection(
        &mut self,
        conn: ConnectionId,
        peer: PeerId,
        _: &Multiaddr,
        _: Direction,
        _: PortUse,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        if self
            .expected
            .get(&conn)
            .is_some_and(|key| key.peer_id != peer)
        {
            return Err(ConnectionDenied::new(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Carrier expected peer mismatch",
            )));
        }
        self.handler(conn, peer)
    }
    fn on_swarm_event(&mut self, event: FromSwarm) {
        let mut slots = self.slots.lock().expect("Carrier stream slots");
        match event {
            FromSwarm::ConnectionEstablished(event) => {
                slots.entry(event.peer_id).or_default().established += 1;
            }
            FromSwarm::ConnectionClosed(event) => {
                slots.entry(event.peer_id).or_default().established = event.remaining_established;
                self.activity.remove(&event.connection_id);
                self.expected.remove(&event.connection_id);
                prune(&mut slots);
            }
            FromSwarm::DialFailure(event) => {
                self.expected.remove(&event.connection_id);
            }
            _ => {}
        }
    }
    fn on_connection_handler_event(
        &mut self,
        peer: PeerId,
        conn: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        self.queue
            .push_back(ToSwarm::GenerateEvent((peer, conn, event)));
    }
    fn poll(
        &mut self,
        _: &mut TaskContext<'_>,
    ) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
        self.queue.pop_front().map_or(Poll::Pending, Poll::Ready)
    }
}
