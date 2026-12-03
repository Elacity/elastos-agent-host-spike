//! Canonical authenticated keys and explicit, immutable TCP dial locations.
use super::*;
use libp2p::{identity, multiaddr::Protocol, Multiaddr, PeerId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Libp2pPeerKey {
    pub(super) ed25519: [u8; 32],
    pub(super) peer_id: PeerId,
}

impl Libp2pPeerKey {
    pub fn from_did(did: &str) -> Result<Self> {
        let ed25519 = decode_did_key(did)?.to_bytes();
        validate_canonical_ed25519_verifying_key_bytes(ed25519)?;
        let public = identity::ed25519::PublicKey::try_from_bytes(&ed25519)?;
        Ok(Self {
            ed25519,
            peer_id: PeerId::from_public_key(&public.into()),
        })
    }

    pub fn from_peer_id(peer_id: PeerId) -> Result<Self> {
        anyhow::ensure!(
            peer_id.as_ref().code() == 0,
            "Carrier requires an inline peer key"
        );
        let public = identity::PublicKey::try_decode_protobuf(peer_id.as_ref().digest())?;
        anyhow::ensure!(
            public.key_type() == identity::KeyType::Ed25519,
            "Carrier requires Ed25519"
        );
        let ed25519 = public.clone().try_into_ed25519()?.to_bytes();
        validate_canonical_ed25519_verifying_key_bytes(ed25519)?;
        anyhow::ensure!(
            PeerId::from_public_key(&public) == peer_id,
            "Carrier peer identity mismatch"
        );
        Ok(Self { ed25519, peer_id })
    }

    pub fn did(self) -> String {
        encode_did_key(
            &validate_canonical_ed25519_verifying_key_bytes(self.ed25519)
                .expect("validated Carrier key"),
        )
        .expect("canonical Carrier DID")
    }

    pub(super) fn observation(self) -> Result<CarrierTransportObservation> {
        CarrierTransportObservation::checked_sender_runtime_did(self.did())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Libp2pPeerAddr {
    pub key: Libp2pPeerKey,
    pub addrs: Vec<Multiaddr>,
}
impl From<Libp2pPeerKey> for Libp2pPeerAddr {
    fn from(key: Libp2pPeerKey) -> Self {
        Self {
            key,
            addrs: Vec::new(),
        }
    }
}

pub(super) fn valid_addr(addr: &Multiaddr, expected: PeerId) -> bool {
    let mut parts = addr.iter();
    let concrete = match parts.next() {
        Some(Protocol::Ip4(ip)) => !ip.is_unspecified(),
        Some(Protocol::Ip6(ip)) => !ip.is_unspecified(),
        _ => false,
    };
    concrete
        && matches!(parts.next(), Some(Protocol::Tcp(p)) if p != 0)
        && match parts.next() {
            None => true,
            Some(Protocol::P2p(peer)) => peer == expected && parts.next().is_none(),
            _ => false,
        }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    backend: String,
    v: u8,
    endpoints: Vec<TicketEndpoint>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TicketEndpoint {
    did: String,
    addrs: Vec<String>,
}

pub(super) fn decode_ticket(ticket: &str) -> Vec<Libp2pPeerAddr> {
    fn decode(ticket: &str) -> Result<Vec<Libp2pPeerAddr>> {
        anyhow::ensure!(ticket.len() <= 8192, "Carrier ticket bound");
        let bytes = data_encoding::BASE32_NOPAD.decode(ticket.to_ascii_uppercase().as_bytes())?;
        let ticket: Ticket = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            ticket.backend == "libp2p" && ticket.v == 1,
            "Carrier ticket version"
        );
        anyhow::ensure!(
            !ticket.endpoints.is_empty() && ticket.endpoints.len() <= 8,
            "Carrier endpoint bound"
        );
        let mut total = 0;
        let mut out = Vec::new();
        for endpoint in ticket.endpoints {
            let key = Libp2pPeerKey::from_did(&endpoint.did)?;
            anyhow::ensure!(
                !endpoint.addrs.is_empty(),
                "Carrier ticket has no locations"
            );
            total += endpoint.addrs.len();
            anyhow::ensure!(total <= 8, "Carrier address bound");
            let addrs = endpoint
                .addrs
                .iter()
                .map(|a| a.parse())
                .collect::<std::result::Result<Vec<Multiaddr>, _>>()?;
            anyhow::ensure!(
                addrs.iter().all(|a| valid_addr(a, key.peer_id)),
                "Carrier address invalid"
            );
            out.push(Libp2pPeerAddr { key, addrs });
        }
        Ok(out)
    }
    decode(ticket).unwrap_or_default()
}

pub(super) fn encode_ticket(addr: &Libp2pPeerAddr) -> Result<String> {
    let bytes = serde_json::to_vec(&Ticket {
        backend: "libp2p".into(),
        v: 1,
        endpoints: vec![TicketEndpoint {
            did: addr.key.did(),
            addrs: addr.addrs.iter().map(ToString::to_string).collect(),
        }],
    })?;
    let ticket = data_encoding::BASE32_NOPAD.encode(&bytes);
    anyhow::ensure!(
        !decode_ticket(&ticket).is_empty(),
        "Carrier ticket address invalid"
    );
    Ok(ticket)
}
