//! Home's packets over the one connection module the owner chose, instead of
//! the built-in sockets.
//!
//! The module moves sealed packets between Homes that it knows by their public
//! key. Identity, encryption and every message rule stay in Home: a packet is
//! sealed before the module sees it, and a wrong sender key fails the
//! handshake. While a link is in use the endpoint has no socket of its own.
use std::io;
use std::sync::{mpsc::SyncSender, Arc, Mutex};
use std::task::{Context, Poll};

use iroh::address_lookup::{AddressLookup, EndpointData, EndpointInfo, Item};
use iroh::endpoint::transports::{
    CustomEndpoint, CustomSender, CustomTransport, RecvInfo, Transmit,
};
use iroh::{EndpointId, TransportAddr};
use iroh_base::CustomAddr;
use tokio::sync::mpsc;

/// The address kind of a module link. Its data is the peer's public key.
const TRANSPORT_ID: u64 = 0x0045_4c41_5354_4f53;

pub(crate) type PeerKey = [u8; 32];
pub(crate) type Packet = (PeerKey, Vec<u8>);

/// Takes Home's sealed packets to the Homes they are for.
pub(crate) trait Outgoing: std::fmt::Debug + Send + Sync {
    /// A busy line loses the packet, and Home sends it again.
    fn send(&self, peer: PeerKey, packet: Vec<u8>);
}

impl Outgoing for SyncSender<Packet> {
    fn send(&self, peer: PeerKey, packet: Vec<u8>) {
        let _ = self.try_send((peer, packet));
    }
}

/// The two ends a loaded module hangs on. With nobody at the other end the
/// link carries nothing: Home runs, and reaches nobody.
#[derive(Debug)]
pub struct ModuleLink {
    outgoing: Box<dyn Outgoing>,
    incoming: Mutex<Option<mpsc::Receiver<Packet>>>,
    // Keeps `incoming` open when no module holds the other end.
    _held: mpsc::Sender<Packet>,
}

impl ModuleLink {
    pub(crate) fn new(
        outgoing: impl Outgoing + 'static,
        incoming: (mpsc::Sender<Packet>, mpsc::Receiver<Packet>),
    ) -> Arc<Self> {
        Arc::new(Self {
            outgoing: Box::new(outgoing),
            incoming: Mutex::new(Some(incoming.1)),
            _held: incoming.0,
        })
    }

    /// A chosen module that could not be used. Home does not connect in
    /// another way behind the owner's back.
    pub(crate) fn unconnected() -> Arc<Self> {
        Self::new(std::sync::mpsc::sync_channel(1).0, mpsc::channel(1))
    }
}

fn address_of(peer: &PeerKey) -> CustomAddr {
    CustomAddr::from((TRANSPORT_ID, &peer[..]))
}

fn peer_of(address: &CustomAddr) -> Option<PeerKey> {
    (address.id() == TRANSPORT_ID)
        .then(|| address.data().try_into().ok())
        .flatten()
}

/// An address another Home can dial directly: an IP address, or its public
/// key on a module link.
pub(super) fn is_direct(transport: &TransportAddr) -> bool {
    match transport {
        TransportAddr::Ip(_) => true,
        TransportAddr::Custom(address) => peer_of(address).is_some(),
        _ => false,
    }
}

/// A peer that may be at any of these addresses of a link.
#[cfg(unix)]
pub(super) fn endpoint_address(
    peer: EndpointId,
    addresses: impl IntoIterator<Item = PeerKey>,
) -> iroh::EndpointAddr {
    let addresses = addresses.into_iter();
    let addresses = addresses.map(|address| TransportAddr::Custom(address_of(&address)));
    iroh::EndpointAddr::from_parts(peer, addresses)
}

/// The address on a link that a connection uses.
#[cfg(unix)]
pub(super) fn link_address(transport: &TransportAddr) -> Option<PeerKey> {
    match transport {
        TransportAddr::Custom(address) => peer_of(address),
        _ => None,
    }
}

/// On a module link every peer is reached by its key alone.
#[derive(Debug, Clone, Copy)]
pub(super) struct ByKey;

impl AddressLookup for ByKey {
    fn publish(&self, _data: &EndpointData) {}

    fn resolve(
        &self,
        id: EndpointId,
    ) -> Option<futures_lite::stream::Boxed<Result<Item, iroh::address_lookup::Error>>> {
        let address = TransportAddr::Custom(address_of(id.as_bytes()));
        let info = EndpointInfo::from_parts(id, EndpointData::new(vec![address]));
        let item = Item::new(info, "connection-module", None);
        Some(Box::pin(futures_lite::stream::once(Ok(item))))
    }
}

/// Hands a link to the endpoint that is being made for `own`.
#[derive(Debug)]
pub(super) struct ModuleTransport {
    pub link: Arc<ModuleLink>,
    pub own: PeerKey,
}

impl CustomTransport for ModuleTransport {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        let mut incoming = self.link.incoming.lock().unwrap_or_else(|e| e.into_inner());
        let incoming = incoming
            .take()
            .ok_or_else(|| io::Error::other("the connection module is already in use"))?;
        Ok(Box::new(ModuleEndpoint {
            own: address_of(&self.own),
            addresses: n0_watcher::Watchable::new(vec![address_of(&self.own)]),
            link: self.link.clone(),
            incoming,
        }))
    }
}

#[derive(Debug)]
struct ModuleEndpoint {
    own: CustomAddr,
    addresses: n0_watcher::Watchable<Vec<CustomAddr>>,
    link: Arc<ModuleLink>,
    incoming: mpsc::Receiver<Packet>,
}

impl CustomEndpoint for ModuleEndpoint {
    fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
        self.addresses.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        Arc::new(ModuleSender(self.link.clone()))
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context,
        bufs: &mut [io::IoSliceMut<'_>],
        metas: &mut [noq_udp::RecvMeta],
        infos: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        let slots = bufs.iter_mut().zip(metas).zip(infos);
        let mut filled = 0;
        for ((buf, meta), info) in slots {
            let (peer, packet) = loop {
                match self.incoming.poll_recv(cx) {
                    // Too large for any packet of ours: not for this endpoint.
                    Poll::Ready(Some((_, packet))) if packet.len() > buf.len() => continue,
                    Poll::Ready(Some(packet)) => break packet,
                    Poll::Ready(None) => {
                        return Poll::Ready(Err(io::Error::other("the connection module ended")))
                    }
                    Poll::Pending if filled > 0 => return Poll::Ready(Ok(filled)),
                    Poll::Pending => return Poll::Pending,
                }
            };
            buf[..packet.len()].copy_from_slice(&packet);
            meta.len = packet.len();
            meta.stride = packet.len();
            *info = RecvInfo::new(address_of(&peer), Some(self.own.clone()));
            filled += 1;
        }
        Poll::Ready(Ok(filled))
    }
}

#[derive(Debug)]
struct ModuleSender(Arc<ModuleLink>);

impl CustomSender for ModuleSender {
    fn is_valid_send_addr(&self, address: &CustomAddr) -> bool {
        peer_of(address).is_some()
    }

    fn poll_send(
        &self,
        _cx: &mut Context,
        to: &CustomAddr,
        _from: Option<&CustomAddr>,
        transmit: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        let peer = peer_of(to).ok_or_else(|| io::Error::other("not a module address"))?;
        let size = transmit.segment_size.unwrap_or(transmit.contents.len());
        for packet in transmit.contents.chunks(size.max(1)) {
            self.0.outgoing.send(peer, packet.to_vec());
        }
        Poll::Ready(Ok(()))
    }
}
