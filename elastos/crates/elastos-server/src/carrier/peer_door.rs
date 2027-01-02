//! The door where other Homes come in: how many connections it holds open for
//! all of them together, and whose. [`crate::connection_places`] says who has
//! to go when there are too many.
//!
//! This Home first knows only an address. After the handshake it knows the key
//! of the other Home, and with it whether that is one of the owner's, a
//! contact of somebody here, or a stranger. Connections that this Home opens
//! itself do not come in here.

use super::*;
use std::collections::BTreeSet;
use std::time::Instant;

use crate::connection_places::{Holder, Place, Places, Rank, MOST_CONNECTIONS};
use iroh::endpoint::{Connection, Incoming, IncomingAddr};
use iroh::protocol::DynProtocolHandler;
use iroh::EndpointId;
use tokio::sync::{oneshot, watch};

/// A Home that takes longer to say who it is goes again.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// The list of known Homes is read again when somebody comes, and no sooner.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How often a connection is asked whether it carried anything.
const USED: Duration = Duration::from_secs(5);
/// Community's meeting point talks with up to 512 Homes all the time, and they
/// are strangers to it.
const HUB: usize = 4;

/// Homes that this one knows, as far as it could read them now.
#[derive(Default)]
pub(super) struct Read {
    /// The owner gave them a permission. `None`: it could not look.
    pub owners: Option<BTreeSet<EndpointId>>,
    pub contacts: BTreeSet<EndpointId>,
    /// Whether `contacts` is all of them. If not, those known before stay.
    pub all: bool,
}

pub(super) type Look = Box<dyn Fn() -> futures_lite::future::Boxed<Read> + Send + Sync>;
pub(super) type Handlers = Vec<(&'static [u8], Box<dyn DynProtocolHandler>)>;

#[derive(Default)]
struct Known {
    owners: BTreeSet<EndpointId>,
    contacts: BTreeSet<EndpointId>,
}

type Seat = Place<oneshot::Sender<()>>;

/// Counts for all endpoints of one Home together.
pub(super) struct Keeper {
    places: Places<oneshot::Sender<()>>,
    /// Where Homes meet that do not know each other yet.
    meeting_points: BTreeSet<EndpointId>,
    known: watch::Sender<Known>,
    look: Look,
    handshake: Duration,
    looked: tokio::sync::Mutex<Option<Instant>>,
}

/// Takes the connections of one endpoint until it is dropped or the endpoint
/// closes.
pub(super) struct PeerDoor {
    task: tokio::task::JoinHandle<()>,
    pub(super) keeper: Arc<Keeper>,
}

impl Drop for PeerDoor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl PeerDoor {
    pub(super) fn open(
        endpoint: &Endpoint,
        handlers: Handlers,
        meeting_points: BTreeSet<EndpointId>,
        hub: bool,
        look: Look,
    ) -> Self {
        let most = MOST_CONNECTIONS * if hub { HUB } else { 1 };
        Self::with(
            endpoint,
            handlers,
            meeting_points,
            Places::new("carrier", most),
            look,
            HANDSHAKE,
        )
    }

    fn with(
        endpoint: &Endpoint,
        handlers: Handlers,
        meeting_points: BTreeSet<EndpointId>,
        places: Places<oneshot::Sender<()>>,
        look: Look,
        handshake: Duration,
    ) -> Self {
        let keeper = Arc::new(Keeper {
            places,
            meeting_points,
            known: watch::Sender::default(),
            look,
            handshake,
            looked: Default::default(),
        });
        Self::kept_by(keeper, endpoint, handlers)
    }

    /// The door of one more endpoint of the same Home. Whoever comes in here
    /// takes a place of the same table, so a second endpoint is no way around it.
    pub(super) fn kept_by(keeper: Arc<Keeper>, endpoint: &Endpoint, handlers: Handlers) -> Self {
        endpoint.set_alpns(handlers.iter().map(|(alpn, _)| alpn.to_vec()).collect());
        let (endpoint, kept) = (endpoint.clone(), keeper.clone());
        let handlers = Arc::new(handlers);
        let task = tokio::spawn(async move {
            // Dropped with this task, and every connection with it.
            let mut visits = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    Some(ended) = visits.join_next() => {
                        if let Err(error) = ended {
                            warn!("carrier: a connection ended badly: {error}");
                        }
                    }
                    incoming = endpoint.accept() => match incoming {
                        Some(incoming) => {
                            if let Some((incoming, place, end)) = kept.let_in(incoming) {
                                let visit = kept.clone().visit(handlers.clone(), incoming, place, end);
                                visits.spawn(visit);
                            }
                        }
                        None => break,
                    }
                }
            }
            // The endpoint is closed. Gossip has work of its own that would go
            // on without connections.
            let ends = handlers.iter().map(|(_, one)| one.shutdown());
            futures_util::future::join_all(ends).await;
        });
        Self { task, keeper }
    }
}

/// Whose place it takes as long as nobody knows its key.
fn holder(from: &IncomingAddr) -> Holder {
    match from {
        IncomingAddr::Ip(address) => Holder::at(address.ip()),
        IncomingAddr::Relay { endpoint_id, .. } => Holder::Named(endpoint_id.to_string()),
        other => Holder::Named(format!("{other:?}")),
    }
}

impl Keeper {
    fn let_in(&self, incoming: Incoming) -> Option<(Incoming, Seat, oneshot::Receiver<()>)> {
        let from = incoming.remote_addr();
        // Anybody can write a wrong address on a first packet. When many come,
        // each has to answer from where it says it is, and until then it costs
        // this Home nothing.
        if matches!(from, IncomingAddr::Ip(_))
            && !incoming.remote_addr_validated()
            && self.places.half_full(Rank::New)
        {
            if let Err(error) = incoming.retry() {
                error.into_incoming().refuse();
            }
            return None;
        }
        // Without an answer the other Home asks again by itself, a little
        // later each time.
        let at = holder(&from);
        if self.places.ask_again(&at) {
            incoming.ignore();
            return None;
        }
        let (end, ended) = oneshot::channel();
        let Some(place) = self.places.enter(at, end) else {
            incoming.refuse();
            return None;
        };
        Some((incoming, place, ended))
    }

    async fn visit(
        self: Arc<Self>,
        handlers: Arc<Handlers>,
        incoming: Incoming,
        place: Seat,
        mut ended: oneshot::Receiver<()>,
    ) {
        let stranger = holder(&incoming.remote_addr());
        let shaken = async {
            let accepting = incoming.accept()?;
            anyhow::Ok(tokio::time::timeout(self.handshake, accepting).await??)
        };
        let conn: Connection = tokio::select! {
            _ = &mut ended => return,
            shaken = shaken => match shaken {
                Ok(conn) => conn,
                Err(error) => {
                    debug!("carrier: no handshake: {error:#}");
                    return;
                }
            },
        };
        let Some((_, handler)) = handlers.iter().find(|(alpn, _)| *alpn == conn.alpn()) else {
            return;
        };
        let peer = conn.remote_id();
        let mut known = self.known.subscribe();
        let seat = |known: &Known| {
            let named = || Holder::Named(peer.to_string());
            if known.owners.contains(&peer) || known.contacts.contains(&peer) {
                self.places.never_hold_back(stranger.clone());
            }
            if known.owners.contains(&peer) {
                place.seat(Rank::Owner, named());
            } else if known.contacts.contains(&peer) || self.meeting_points.contains(&peer) {
                place.seat(Rank::Known, named());
            } else {
                place.seat(Rank::Stranger, stranger.clone());
            }
        };
        seat(&known.borrow_and_update());
        tokio::spawn(self.clone().look_again());

        // This holds no connection that its handler has let go.
        let weak = conn.weak_handle();
        let closed = weak.closed();
        let handled = handler.accept(conn);
        tokio::pin!(closed, handled);
        let mut handling = true;
        let mut carried = 0;
        let mut look = tokio::time::interval(USED);
        loop {
            tokio::select! {
                _ = &mut ended => {
                    if let Some(conn) = weak.upgrade() {
                        conn.close(2u32.into(), b"too many connections");
                    }
                    break;
                }
                _ = &mut closed => break,
                result = &mut handled, if handling => {
                    handling = false;
                    if let Err(error) = result {
                        debug!("carrier: a connection ended: {error}");
                    }
                }
                Ok(()) = known.changed() => seat(&known.borrow_and_update()),
                _ = look.tick() => {
                    let now = weak.upgrade().map_or(carried, |conn| {
                        let stats = conn.stats();
                        stats.frame_rx.stream + stats.frame_tx.stream
                    });
                    if now != carried {
                        carried = now;
                        place.used();
                    }
                }
            }
        }
        drop(place);
        if handling {
            // It ends with its connection.
            let _ = handled.await;
        }
    }

    /// Reads again who is known. A connection that is open already gets the
    /// place that belongs to it then.
    async fn look_again(self: Arc<Self>) {
        // Somebody else is looking.
        let Ok(mut looked) = self.looked.try_lock() else {
            return;
        };
        if looked.is_some_and(|at| at.elapsed() < LOOK_AGAIN) {
            return;
        }
        let Read {
            owners,
            mut contacts,
            all,
        } = (self.look)().await;
        *looked = Some(Instant::now());
        self.known.send_if_modified(|known| {
            let owners = owners.unwrap_or_else(|| known.owners.clone());
            if !all {
                contacts.extend(&known.contacts);
            }
            let changed = known.owners != owners || known.contacts != contacts;
            (known.owners, known.contacts) = (owners, contacts);
            changed
        });
    }
}

/// Reads the Homes that this Home knows from what it has stored.
pub(super) fn look_at_known(data_dir: PathBuf, gossip_state: Arc<Mutex<GossipState>>) -> Look {
    Box::new(move || {
        let (data_dir, gossip_state) = (data_dir.clone(), gossip_state.clone());
        Box::pin(async move {
            let network = gossip_state.lock().await.browser_exit_network.clone();
            let look = tokio::task::spawn_blocking(move || read_known(&data_dir, network));
            look.await.unwrap_or_default()
        })
    })
}

fn read_known(
    data_dir: &Path,
    network: Option<crate::collaboration_network::VerifiedCollaborationNetworkProfile>,
) -> Read {
    let keys = |dids: BTreeSet<String>| {
        let key = |did: &String| did_to_public_key(did);
        dids.iter().filter_map(key).collect()
    };
    let owners = load_operator_control(data_dir).ok().map(|config| {
        let allowed = config
            .peers
            .into_iter()
            .filter(|peer| !peer.allow.is_empty());
        keys(allowed.map(|peer| peer.did).collect())
    });
    // A locked Home cannot read who its contacts are.
    let (contacts, all) = match network {
        Some(network) if !crate::shared_files::home_is_locked(data_dir) => {
            crate::api::gateway::carrier_contacts(data_dir, &network)
        }
        _ => Default::default(),
    };
    Read {
        owners,
        contacts: keys(contacts),
        all,
    }
}

/// The next request stream of a peer, or `None` when its connection is over.
/// Homes open no one-way stream here, and nothing reads one: a peer that does
/// loses the connection.
pub(crate) async fn next_request_stream(
    conn: &iroh::endpoint::Connection,
) -> Option<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
    tokio::select! {
        streams = conn.accept_bi() => streams.ok(),
        _ = conn.accept_uni() => {
            conn.close(1u32.into(), b"one-way stream");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::wait_for_direct_endpoint_addr;
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// Keeps each connection until it ends.
    #[derive(Debug)]
    struct Hold;

    impl ProtocolHandler for Hold {
        async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
            conn.closed().await;
            Ok(())
        }
    }

    type List = Arc<StdMutex<Option<(BTreeSet<EndpointId>, BTreeSet<EndpointId>)>>>;

    struct Home {
        endpoint: Endpoint,
        address: iroh::EndpointAddr,
        places: Places<oneshot::Sender<()>>,
        /// The owner's Homes and the contacts. `None`: nobody can read them.
        list: List,
        door: PeerDoor,
    }

    async fn endpoint() -> Endpoint {
        Endpoint::builder(iroh::endpoint::presets::Minimal)
            .transport_config(carrier_transport_config())
            .bind()
            .await
            .unwrap()
    }

    /// Two places for new ones, two for strangers, three for contacts and two
    /// for the owner's own.
    async fn home(handshake: Duration) -> Home {
        let endpoint = endpoint().await;
        let places = Places::with_rooms("test", [2, 2, 3, 2]);
        let list = List::default();
        let read = list.clone();
        let look: Look = Box::new(move || {
            let read = read.lock().unwrap().clone().map(|(owners, contacts)| Read {
                owners: Some(owners),
                contacts,
                all: true,
            });
            Box::pin(async move { read.unwrap_or_default() })
        });
        let door = PeerDoor::with(
            &endpoint,
            vec![(CARRIER_ALPN, Hold.into())],
            BTreeSet::new(),
            places.clone(),
            look,
            handshake,
        );
        let address = wait_for_direct_endpoint_addr(&endpoint).await;
        Home {
            endpoint,
            address,
            places,
            list,
            door,
        }
    }

    impl Home {
        /// Its door at this computer's own 127.0.0.1. What is sent there arrives
        /// from there; what goes to Docker's address arrives from another one.
        fn door_here(&self) -> std::net::SocketAddr {
            let door = self.address.ip_addrs().find(|address| address.is_ipv4());
            let port = door.expect("an IPv4 address").port();
            std::net::SocketAddr::from(([127, 0, 0, 1], port))
        }

        async fn from(&self, peer: &Endpoint) -> Connection {
            let connect = peer.connect(self.address.clone(), CARRIER_ALPN);
            tokio::time::timeout(Duration::from_secs(20), connect)
                .await
                .expect("the door does not open")
                .unwrap()
        }

        async fn end(self) {
            drop(self.door);
            self.endpoint.close().await;
        }
    }

    async fn soon(what: &str, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < until, "{what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn strangers_push_out_strangers_and_neither_contacts_nor_the_owner() {
        let home = home(HANDSHAKE).await;
        let (own, contact) = (endpoint().await, endpoint().await);
        *home.list.lock().unwrap() = Some(([own.id()].into(), [contact.id()].into()));
        // The first one makes Home look. The others are known when they come.
        let first = home.from(&own).await;
        let second = home.from(&contact).await;
        let mut strangers = vec![];
        for _ in 0..12 {
            let stranger = endpoint().await;
            let conn = home.from(&stranger).await;
            strangers.push((stranger, conn));
        }
        let open = |conn: &Connection| conn.close_reason().is_none();
        soon("strangers have no limit", || {
            strangers.iter().filter(|(_, conn)| open(conn)).count() <= 2
        })
        .await;
        assert!(open(&first) && open(&second));
        let again = home.from(&contact).await;
        soon("the contact got no place", || {
            let table = home.places.taken();
            table[Rank::Known as usize] == 2 && table[Rank::Owner as usize] == 1
        })
        .await;
        assert!(open(&again));
        home.end().await;
    }

    /// The other Home was let in as a stranger. When its person becomes a
    /// contact the open connection gets the better place, and it keeps that
    /// while nobody can read the list.
    #[tokio::test]
    async fn a_connection_gets_the_place_of_who_it_belongs_to_now() {
        let home = home(HANDSHAKE).await;
        let friend = endpoint().await;
        let conn = home.from(&friend).await;
        let ranks = || home.places.taken()[1..].to_vec();
        soon("it is no stranger", || ranks() == [1, 0, 0]).await;
        *home.list.lock().unwrap() = Some((BTreeSet::new(), [friend.id()].into()));
        tokio::time::sleep(LOOK_AGAIN).await;
        let one = home.from(&endpoint().await).await;
        soon("it is still a stranger", || ranks()[1] == 1).await;
        *home.list.lock().unwrap() = None;
        tokio::time::sleep(LOOK_AGAIN).await;
        let two = home.from(&endpoint().await).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(ranks()[1], 1, "a list nobody could read counted as empty");
        assert!(conn.close_reason().is_none());
        drop((one, two));
        home.end().await;
    }

    /// Home has more than one endpoint when the owner uses a connection module,
    /// and for the other Homes on its computer.
    #[tokio::test]
    async fn a_second_endpoint_is_no_way_around_the_limit() {
        let home = home(HANDSHAKE).await;
        let second = endpoint().await;
        let handlers: Handlers = vec![(CARRIER_ALPN, Hold.into())];
        let beside = PeerDoor::kept_by(home.door.keeper.clone(), &second, handlers);
        let there = wait_for_direct_endpoint_addr(&second).await;
        let contact = endpoint().await;
        *home.list.lock().unwrap() = Some((BTreeSet::new(), [contact.id()].into()));
        let known = home.from(&contact).await;
        let mut strangers = vec![];
        for turn in 0..8 {
            let stranger = endpoint().await;
            let conn = match turn % 2 {
                0 => home.from(&stranger).await,
                _ => stranger.connect(there.clone(), CARRIER_ALPN).await.unwrap(),
            };
            strangers.push((stranger, conn));
        }
        let open = |conn: &Connection| conn.close_reason().is_none();
        soon("both together hold more than one may", || {
            strangers.iter().filter(|(_, conn)| open(conn)).count() <= 2
        })
        .await;
        let again = contact.connect(there, CARRIER_ALPN).await.unwrap();
        soon("the second one does not know who is a contact", || {
            home.places.taken()[Rank::Known as usize] == 2
        })
        .await;
        assert!(open(&known) && open(&again));
        drop(beside);
        second.close().await;
        home.end().await;
    }

    /// Between many strangers at its own address a contact could not get in, if
    /// that address was held back.
    #[tokio::test]
    async fn an_address_of_a_contact_is_not_held_back() {
        let home = home(HANDSHAKE).await;
        let door = home.door_here();
        let address = iroh::EndpointAddr::new(home.endpoint.id()).with_ip_addr(door);
        let at = Holder::at(door.ip());
        let from = |peer: Endpoint| {
            let address = address.clone();
            async move {
                let conn = peer.connect(address, CARRIER_ALPN).await.unwrap();
                (peer, conn)
            }
        };
        let contact = endpoint().await;
        let id = contact.id();
        let strangers = [from(endpoint().await).await, from(endpoint().await).await];
        soon("there is no crowd", || home.places.taken()[1] == 2).await;
        let held_back = || (0..50).any(|_| home.places.ask_again(&at));
        assert!(held_back(), "a crowd of strangers is not held back");
        *home.list.lock().unwrap() = Some((BTreeSet::new(), [id].into()));
        tokio::time::sleep(LOOK_AGAIN).await;
        let contact = from(contact).await;
        soon("it is a stranger", || home.places.taken()[2] == 1).await;
        drop(contact);
        let more = from(endpoint().await).await;
        soon("there is no crowd", || home.places.taken()[1] == 2).await;
        assert!(!held_back(), "a contact could not get in here");
        drop((strangers, more));
        home.end().await;
    }

    /// Says when it was told to stop.
    #[derive(Debug)]
    struct Stops(Arc<std::sync::atomic::AtomicBool>);

    impl ProtocolHandler for Stops {
        async fn accept(&self, _: Connection) -> std::result::Result<(), AcceptError> {
            Ok(())
        }

        async fn shutdown(&self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn a_closed_endpoint_stops_what_answered_there() {
        let endpoint = endpoint().await;
        let stopped = [(); 2].map(|()| Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let handlers: Handlers = vec![
            (CARRIER_ALPN, Stops(stopped[0].clone()).into()),
            (OPERATOR_ALPN, Stops(stopped[1].clone()).into()),
        ];
        let _door = PeerDoor::with(
            &endpoint,
            handlers,
            BTreeSet::new(),
            Places::new("test", MOST_CONNECTIONS),
            Box::new(|| Box::pin(async { Read::default() })),
            HANDSHAKE,
        );
        let all = || {
            stopped
                .iter()
                .all(|one| one.load(std::sync::atomic::Ordering::SeqCst))
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!all(), "it stopped before the endpoint closed");
        endpoint.close().await;
        soon("something still works for a closed endpoint", all).await;
    }

    /// What a Home says first is taken down by somebody who never answers, and
    /// sent to `home` from an address of its own for each. Two packets each.
    async fn begin_handshakes(home: &Home, how_many: usize) -> Vec<tokio::net::UdpSocket> {
        let mute = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let caller = endpoint().await;
        let nowhere =
            iroh::EndpointAddr::new(home.endpoint.id()).with_ip_addr(mute.local_addr().unwrap());
        let door = home.door_here();
        let (mut begun, mut callers) = (0, vec![]);
        for _ in 0..how_many {
            let connect = caller.connect(nowhere.clone(), CARRIER_ALPN);
            let heard = async {
                let from = tokio::net::UdpSocket::bind("0.0.0.0:0").await.unwrap();
                let mut packet = [0; 2048];
                loop {
                    let Ok(size) = mute.recv(&mut packet).await else {
                        continue;
                    };
                    from.send_to(&packet[..size], door).await.unwrap();
                    begun += 1;
                    if begun % 2 == 0 {
                        return from;
                    }
                }
            };
            tokio::select! {
                _ = connect => unreachable!("nobody answers"),
                from = heard => callers.push(from),
            }
        }
        callers
    }

    /// Somebody begins many handshakes and ends none. They take the places of
    /// new ones, for a short time, and a contact still comes in.
    #[tokio::test]
    async fn handshakes_that_never_end_keep_nobody_out() {
        let home = home(Duration::from_secs(3)).await;
        let contact = endpoint().await;
        *home.list.lock().unwrap() = Some((BTreeSet::new(), [contact.id()].into()));
        let _callers = begin_handshakes(&home, 6).await;
        soon("no handshake was begun", || home.places.taken()[0] > 0).await;
        assert!(home.places.taken()[0] <= 2);
        let conn = home.from(&contact).await;
        assert!(conn.close_reason().is_none());
        soon("they keep their places", || home.places.taken()[0] == 0).await;
        home.end().await;
    }

    /// Anybody can write a wrong address on a first packet. While many
    /// handshakes are under way, whoever begins one has to show first that it is
    /// at its address, and until then it takes no place from anybody.
    #[tokio::test]
    async fn in_a_crowd_a_first_packet_only_gets_the_question_where_it_is_from() {
        let home = home(HANDSHAKE).await;
        let callers = begin_handshakes(&home, 6).await;
        let mut kinds = vec![];
        for caller in &callers {
            let mut answer = [0; 2048];
            let heard = caller.recv(&mut answer);
            tokio::time::timeout(Duration::from_secs(20), heard)
                .await
                .expect("the door says nothing")
                .unwrap();
            // Of a QUIC packet: that its head is a long one, and its type.
            kinds.push(answer[0] & 0xb0);
        }
        let (handshake, question) = (0x80, 0xb0);
        assert_eq!(kinds[..2], [handshake; 2], "there is no crowd yet");
        assert_eq!(kinds[2..], [question; 4], "a first packet took a place");
        assert_eq!(home.places.taken()[0], 2);
        home.end().await;
    }
}
