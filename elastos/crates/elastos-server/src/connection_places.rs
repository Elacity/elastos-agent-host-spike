//! How many connections Home holds open for everybody together, and who has to
//! go when there is no place left.
//!
//! Each connection that somebody opens to Home has a place in one of four
//! rooms. Each room has a fixed size, and nobody gets a place in another one.
//! So strangers can fill only the rooms of strangers, however many they are.
//!
//! In a full room the newcomer gets a place and another connection ends: of
//! those who hold most places there, the one not used for longest. A person
//! who has few connections keeps them while somebody else has many.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The most connections of one kind, for everybody together.
pub(crate) const MOST_CONNECTIONS: usize = 2048;
/// How often a full room is named in the log.
const TELL_AGAIN: Duration = Duration::from_secs(60);
/// Of all that come from a crowded address, one gets in after each such time.
const PACE: Duration = Duration::from_millis(5);
const MOST_WELCOME: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rank {
    /// It has not said anything yet that Home can go by.
    New,
    Stranger,
    /// Somebody with a sign-in, or the Home of a contact.
    Known,
    Owner,
}

/// Whose places are counted together.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Holder {
    Address(IpAddr),
    Named(String),
}

impl Holder {
    /// One computer can have every address of an IPv6 network, so the network
    /// is what counts.
    pub(crate) fn at(address: IpAddr) -> Self {
        Self::Address(match address.to_canonical() {
            IpAddr::V6(v6) => {
                let network = u128::from(v6) & !u128::from(u64::MAX);
                IpAddr::V6(Ipv6Addr::from(network))
            }
            v4 => v4,
        })
    }
}

#[derive(Default)]
struct Room {
    size: usize,
    taken: usize,
    /// For each holder its connections, the one not used for longest first.
    holders: HashMap<Holder, BTreeSet<(u64, u64)>>,
}

struct Held<E> {
    rank: Rank,
    holder: Holder,
    used: u64,
    /// Ends the connection when it is dropped.
    _end: E,
}

struct Table<E> {
    door: &'static str,
    rooms: [Room; 4],
    held: HashMap<u64, Held<E>>,
    /// The order in which things happened. No clock is asked.
    turn: u64,
    /// Connections that are not gone yet, with those that were told to end.
    open: usize,
    most_open: usize,
    told: Option<Instant>,
    /// When the last one from a crowded address got in.
    from_crowd: Option<Instant>,
    /// Those at an address of somebody Home knows do not wait.
    welcome: HashSet<Holder>,
}

impl<E> Table<E> {
    fn next(&mut self) -> u64 {
        self.turn += 1;
        self.turn
    }

    fn put(&mut self, id: u64, held: Held<E>) {
        let room = &mut self.rooms[held.rank as usize];
        room.taken += 1;
        let of_holder = room.holders.entry(held.holder.clone()).or_default();
        of_holder.insert((held.used, id));
        self.held.insert(id, held);
    }

    fn take(&mut self, id: u64) -> Option<Held<E>> {
        let held = self.held.remove(&id)?;
        let room = &mut self.rooms[held.rank as usize];
        room.taken -= 1;
        if let Some(of_holder) = room.holders.get_mut(&held.holder) {
            of_holder.remove(&(held.used, id));
            if of_holder.is_empty() {
                room.holders.remove(&held.holder);
            }
        }
        Some(held)
    }

    /// Ends connections until the room of `rank` holds no more than it can.
    /// `newcomer` stays. The caller drops what it gets, which ends them, once
    /// the table is free again: all others wait for the table.
    #[must_use]
    fn make_room(&mut self, rank: Rank, newcomer: u64) -> Vec<Held<E>> {
        let mut gone = Vec::new();
        loop {
            let room = &self.rooms[rank as usize];
            if room.taken <= room.size {
                return gone;
            }
            let longest_unused = |of_holder: &BTreeSet<(u64, u64)>| {
                let other = of_holder.iter().find(|(_, id)| *id != newcomer)?;
                Some((of_holder.len(), std::cmp::Reverse(*other)))
            };
            let Some((_, std::cmp::Reverse((_, id)))) =
                room.holders.values().filter_map(longest_unused).max()
            else {
                return gone;
            };
            gone.extend(self.take(id));
            if self.told.is_none_or(|told| told.elapsed() >= TELL_AGAIN) {
                self.told = Some(Instant::now());
                eprintln!(
                    "[connections] {}: too many at once ({rank:?}); ending the ones not used for longest",
                    self.door
                );
            }
        }
    }
}

pub(crate) struct Places<E>(Arc<Mutex<Table<E>>>);

impl<E> Clone for Places<E> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<E> Places<E> {
    /// `most` places in all: a quarter for connections that are new, a quarter
    /// for strangers, three eighths for people Home knows, and an eighth for
    /// the owner.
    pub(crate) fn new(door: &'static str, most: usize) -> Self {
        let part = (most / 8).max(2);
        Self::with_rooms(door, [2 * part, 2 * part, 3 * part, part])
    }

    pub(crate) fn with_rooms(door: &'static str, sizes: [usize; 4]) -> Self {
        let most: usize = sizes.iter().sum();
        Self(Arc::new(Mutex::new(Table {
            door,
            rooms: sizes.map(|size| Room {
                size,
                ..Room::default()
            }),
            held: HashMap::new(),
            turn: 0,
            open: 0,
            most_open: most + most / 4,
            told: None,
            from_crowd: None,
            welcome: HashSet::new(),
        })))
    }

    fn table(&self) -> MutexGuard<'_, Table<E>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for a connection that has just come. `end` is dropped when it
    /// has to go. `None` when more than a few of those that were told to end
    /// are still open: then this one ends instead.
    pub(crate) fn enter(&self, holder: Holder, end: E) -> Option<Place<E>> {
        let mut table = self.table();
        if table.open >= table.most_open {
            return None;
        }
        table.open += 1;
        let id = table.next();
        let new = Held {
            rank: Rank::New,
            holder,
            used: id,
            _end: end,
        };
        table.put(id, new);
        let gone = table.make_room(Rank::New, id);
        drop(table);
        drop(gone);
        Some(Place {
            places: self.clone(),
            id,
        })
    }

    /// Moves a connection to the room of who it turned out to be.
    pub(crate) fn seat(&self, id: u64, rank: Rank, holder: Holder) {
        let mut table = self.table();
        let same = |held: &Held<E>| held.rank == rank && held.holder == holder;
        if table.held.get(&id).is_none_or(same) {
            return;
        }
        let used = table.next();
        if let Some(mut held) = table.take(id) {
            (held.rank, held.holder, held.used) = (rank, holder, used);
            table.put(id, held);
            let gone = table.make_room(rank, id);
            drop(table);
            drop(gone);
        }
    }

    /// The connection was used just now. One that is new stays where it came
    /// in, so sending a byte now and then keeps no place there.
    pub(crate) fn used(&self, id: u64) {
        let mut table = self.table();
        if table
            .held
            .get(&id)
            .is_none_or(|held| held.rank == Rank::New)
        {
            return;
        }
        let used = table.next();
        if let Some(mut held) = table.take(id) {
            held.used = used;
            table.put(id, held);
        }
    }

    pub(crate) fn rank(&self, id: u64) -> Option<Rank> {
        self.table().held.get(&id).map(|held| held.rank)
    }

    /// How many places of each room are taken.
    #[cfg(test)]
    pub(crate) fn taken(&self) -> [usize; 4] {
        self.table().rooms.each_ref().map(|room| room.taken)
    }

    /// Somebody Home knows came from here and may come again. If strangers crowd
    /// here too, it could not get through between them.
    pub(crate) fn never_hold_back(&self, address: Holder) {
        let mut table = self.table();
        // People move about. Whoever is here is noted again.
        if table.welcome.len() >= MOST_WELCOME {
            table.welcome.clear();
        }
        table.welcome.insert(address);
    }

    /// Whether a newcomer has to ask again: `holder` has more than an eighth of
    /// the room for new ones or for strangers, more than half of that room is
    /// taken, and somebody from such a crowd got in just now. Those who are sent
    /// away may come back at once, and that work would make everybody wait.
    /// A `false` counts as the one who got in.
    pub(crate) fn ask_again(&self, holder: &Holder) -> bool {
        let mut table = self.table();
        let crowd = [Rank::New, Rank::Stranger].into_iter().any(|rank| {
            let room = &table.rooms[rank as usize];
            let of_holder = room.holders.get(holder).map_or(0, BTreeSet::len);
            room.taken * 2 > room.size && of_holder * 8 > room.size
        });
        if !crowd || table.welcome.contains(holder) {
            return false;
        }
        if table.from_crowd.is_some_and(|last| last.elapsed() < PACE) {
            return true;
        }
        table.from_crowd = Some(Instant::now());
        false
    }

    /// Whether more than half of a room is taken.
    pub(crate) fn half_full(&self, rank: Rank) -> bool {
        let table = self.table();
        let room = &table.rooms[rank as usize];
        room.taken * 2 > room.size
    }
}

/// One connection's place. It is free again when this is dropped.
pub(crate) struct Place<E> {
    places: Places<E>,
    id: u64,
}

impl<E> Place<E> {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn seat(&self, rank: Rank, holder: Holder) {
        self.places.seat(self.id, rank, holder);
    }

    pub(crate) fn used(&self) {
        self.places.used(self.id);
    }
}

impl<E> Drop for Place<E> {
    fn drop(&mut self) {
        let mut table = self.places.table();
        table.open -= 1;
        let held = table.take(self.id);
        drop(table);
        drop(held);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Ended = std::sync::mpsc::Receiver<()>;
    type End = std::sync::mpsc::Sender<()>;

    fn address(last: u8) -> Holder {
        Holder::at(IpAddr::from([192, 0, 2, last]))
    }

    fn come(places: &Places<End>, holder: Holder) -> (Place<End>, Ended) {
        let (end, ended) = std::sync::mpsc::channel();
        (places.enter(holder, end).expect("a place"), ended)
    }

    fn open(ended: &Ended) -> bool {
        ended.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty)
    }

    /// Ending a connection takes time, and every other connection waits for the
    /// table.
    #[test]
    fn the_table_is_free_while_connections_end() {
        type Shared = Arc<Mutex<Table<Probe>>>;
        struct Probe(Shared, Arc<Mutex<Vec<bool>>>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.1.lock().unwrap().push(self.0.try_lock().is_ok());
            }
        }
        let places = Places::with_rooms("test", [1, 1, 1, 1]);
        let ended = Arc::default();
        let come = || {
            let probe = Probe(places.0.clone(), Arc::clone(&ended));
            places.enter(address(1), probe).expect("a place")
        };
        let (one, _two) = (come(), come());
        drop(one);
        let three = come();
        three.seat(Rank::Known, address(1));
        let four = come();
        four.seat(Rank::Known, address(1));
        drop(four);
        assert_eq!(*ended.lock().unwrap(), [true; 4]);
    }

    /// Of a crowd at one address one gets in after the other, and nobody else
    /// waits for them. The crowd is never locked out.
    #[test]
    fn a_crowd_at_one_address_comes_in_one_after_the_other() {
        for rank in [Rank::New, Rank::Stranger] {
            let places = Places::with_rooms("test", [16, 16, 1, 1]);
            let mut held = vec![];
            let mut comes = |from: u8| {
                let one = come(&places, address(from));
                if rank != Rank::New {
                    one.0.seat(rank, address(from));
                }
                held.push(one);
            };
            (0..8).for_each(|_| comes(1));
            assert!((0..50).all(|_| !places.ask_again(&address(1))), "{rank:?}");
            comes(2);
            assert!(!places.ask_again(&address(1)));
            let begun = Instant::now();
            let in_a_row = (0..50).filter(|_| !places.ask_again(&address(1))).count();
            let turns = begun.elapsed().as_millis() / PACE.as_millis() + 1;
            assert!(in_a_row as u128 <= turns, "{rank:?}: {in_a_row}");
            assert!((0..50).all(|_| !places.ask_again(&address(2))), "{rank:?}");
            assert!((0..50).all(|_| !places.ask_again(&address(3))), "{rank:?}");
            std::thread::sleep(PACE);
            assert!(!places.ask_again(&address(1)), "{rank:?}: locked out");
        }
    }

    /// Strangers come from everywhere without end. Whoever Home knows stays,
    /// and somebody Home knows still comes in.
    #[test]
    fn strangers_take_no_place_of_the_owner_or_of_people_home_knows() {
        let places = Places::new("test", 64);
        let (owner, owner_ended) = come(&places, address(1));
        owner.seat(Rank::Owner, Holder::Named("owner".into()));
        let (friend, friend_ended) = come(&places, address(2));
        friend.seat(Rank::Known, Holder::Named("friend".into()));
        let mut strangers = vec![];
        for turn in 0..10_000_u32 {
            let from = Holder::at(IpAddr::from(turn.to_be_bytes()));
            let (place, ended) = come(&places, from.clone());
            if turn % 2 == 0 {
                place.seat(Rank::Stranger, from);
            }
            strangers.push((place, ended));
            strangers.retain(|(_, ended)| open(ended));
            assert!(strangers.len() <= 32, "{}", strangers.len());
        }
        assert_eq!(strangers.len(), 32);
        assert!(open(&owner_ended) && open(&friend_ended));
        let (late, late_ended) = come(&places, address(3));
        late.seat(Rank::Known, Holder::Named("friend".into()));
        assert!(open(&late_ended));
        assert_eq!(places.rank(late.id()), Some(Rank::Known));
    }

    /// Who holds most gives a place. Somebody with one connection keeps it,
    /// also when it is the oldest of all.
    #[test]
    fn one_who_holds_many_places_gives_one_and_nobody_else() {
        let places = Places::with_rooms("test", [4, 4, 8, 4]);
        let named = |name: &str| Holder::Named(name.into());
        let (quiet, quiet_ended) = come(&places, address(1));
        quiet.seat(Rank::Known, named("quiet"));
        let mut greedy = vec![];
        for _ in 0..20 {
            let (place, ended) = come(&places, address(2));
            place.seat(Rank::Known, named("greedy"));
            greedy.push((place, ended));
        }
        assert!(open(&quiet_ended));
        let still: Vec<bool> = greedy.iter().map(|(_, ended)| open(ended)).collect();
        assert_eq!(still, [vec![false; 13], vec![true; 7]].concat());
    }

    /// Among equals the one not used for longest goes. A new connection gets
    /// no older by sending a byte now and then.
    #[test]
    fn the_connection_not_used_for_longest_goes_first() {
        let places = Places::with_rooms("test", [2, 2, 2, 2]);
        let (first, first_ended) = come(&places, address(1));
        first.seat(Rank::Stranger, address(1));
        let (second, second_ended) = come(&places, address(2));
        second.seat(Rank::Stranger, address(2));
        first.used();
        let (third, third_ended) = come(&places, address(3));
        third.seat(Rank::Stranger, address(3));
        assert!(open(&first_ended) && !open(&second_ended) && open(&third_ended));

        let (slow, slow_ended) = come(&places, address(4));
        let (_next, next_ended) = come(&places, address(5));
        slow.used();
        let (_last, last_ended) = come(&places, address(6));
        assert!(!open(&slow_ended) && open(&next_ended) && open(&last_ended));
    }

    /// Connections that were told to end and have not ended yet count too.
    #[test]
    fn the_whole_number_has_an_end_also_while_others_are_ending() {
        let places: Places<End> = Places::new("test", 16);
        let (end, _ended) = std::sync::mpsc::channel();
        let mut open = vec![];
        while let Some(place) = places.enter(address(1), end.clone()) {
            open.push(place);
            assert!(open.len() <= 20, "no end");
        }
        assert_eq!(open.len(), 20);
        open.truncate(10);
        assert!(places.enter(address(1), end).is_some());
    }

    #[test]
    fn one_computer_with_many_addresses_is_one_holder() {
        let at = |address: &str| Holder::at(address.parse().unwrap());
        assert_eq!(at("2001:db8:1:2::1"), at("2001:db8:1:2:ffff::9"));
        assert_ne!(at("2001:db8:1:2::1"), at("2001:db8:1:3::1"));
        assert_eq!(at("::ffff:192.0.2.7"), at("192.0.2.7"));
        assert_ne!(at("192.0.2.7"), at("192.0.2.8"));
    }
}
