//! The rules of the lines, without a socket, a thread or a clock of its own.
//!
//! A line joins this Home with one other Home. One owner makes an address and
//! gives it to the other. The first Home that answers with it keeps it: later
//! ones are told that it is taken. A packet goes only to a place that has just
//! answered a fresh question, so a copied packet moves no line, and a line is
//! called connected only while the other Home answers.
//!
//! The other owner is somebody, and not this Home: where their Home says it is
//! can be anything. `may_greet` says which places this Home asks.
//!
//! What must survive a restart is in [`Notes`]. A change of them counts only
//! after Home has stored it.
use crate::wire::{
    join_place, split_place, tag_of, Address, Greeting, Key, Kind, LineKeys, Nonce, Secret, Side,
    Tag, MAX_PLACES,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Milliseconds since the module started. Never the clock on the wall.
pub type Millis = u64;

const FORM: u8 = 1;
const MAX_LINES: usize = 64;
/// Lines the owner removed. The other Home hears of it when it asks.
const MAX_REMOVED: usize = 64;
const MAX_NAME: usize = 64;
const MAX_ASKED: usize = 48;
/// A connected line is asked this often, and once a second while it is silent.
const GREET: Millis = 10_000;
const AGAIN: Millis = 1_000;
/// After this silence every known place is tried beside the present one.
const DOUBT: Millis = 3_000;
// Allow two half-second ticks and the page's four-second refresh within 20 seconds.
const LOST: Millis = 4_000;
/// How long a name of a computer counts before it is looked up again.
const NAMED: Millis = 60_000;
const SAVE: Millis = 60_000;
/// Time to ask at the place of a greeting once the present way is lost. A Home
/// that is there greets again, and the sender of a packet can be a false one.
const NEWER: Millis = 2 * LOST;
/// Every Home takes its own port from these. What else listens in a house is
/// asked nothing, because a place there counts only with such a port.
pub const HOME_PORTS: std::ops::Range<u16> = 20_000..32_000;

/// What a later version of this module wrote beside the fields that this one
/// knows. It stays, because Undo can bring the older version back for a while.
type More = serde_json::Map<String, serde_json::Value>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notes {
    form: u8,
    pub port: u16,
    /// Where others find this computer from outside, as the owner typed it.
    outside: String,
    lines: Vec<Line>,
    #[serde(flatten)]
    more: More,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Line {
    name: String,
    #[serde(with = "text")]
    secret: Secret,
    maker: bool,
    /// The other Home. For a maker it is empty until a Home took the address.
    peer: Option<Peer>,
    /// The places in the address, which the other owner chose.
    given: Vec<String>,
    /// Where the other Home said it is, and where it was heard.
    seen: Vec<String>,
    /// Where it answered last. Notes of an earlier version do not say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    heard: Option<String>,
    /// The port of the other Home, once it has answered from it near this computer.
    /// It is the same for both kinds of number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    house_port: Option<u16>,
    end: Option<End>,
    #[serde(flatten)]
    more: More,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Peer(#[serde(with = "text")] Key);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum End {
    /// This owner removed the line.
    Removed,
    /// Another Home has the address.
    Taken,
    /// The other owner removed the line.
    Ended,
}

mod text {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    use serde::{de::Error as _, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 32], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<[u8; 32], D::Error> {
        let text = String::deserialize(from)?;
        let bytes = URL_SAFE_NO_PAD.decode(text).map_err(D::Error::custom)?;
        bytes
            .try_into()
            .map_err(|_| D::Error::custom("not 32 bytes"))
    }
}

impl Line {
    fn side(&self) -> Side {
        if self.maker {
            Side::Maker
        } else {
            Side::Guest
        }
    }

    fn places(&self) -> impl Iterator<Item = &String> {
        let later = self.seen.iter().filter(|place| !self.given.contains(place));
        self.given.iter().chain(later)
    }
}

impl Notes {
    pub fn new(port: u16) -> Self {
        Self {
            form: FORM,
            port,
            outside: String::new(),
            lines: Vec::new(),
            more: More::new(),
        }
    }

    pub fn read(text: &str) -> Option<Self> {
        let notes: Self = serde_json::from_str(text).ok()?;
        (notes.form == FORM && notes.port != 0).then_some(notes)
    }

    pub fn write(&self) -> String {
        serde_json::to_string(self).expect("notes are plain values")
    }
}

/// Another computer's place, and the address of this one that it spoke to. A
/// packet leaves from that address again, because a router between the two lets
/// no other one through. Without it the system chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Way {
    pub to: SocketAddr,
    pub by: Option<IpAddr>,
}

impl From<SocketAddr> for Way {
    fn from(to: SocketAddr) -> Self {
        Self { to, by: None }
    }
}

/// What the engine wants done. The caller does it after the engine is free.
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Send(Way, Vec<u8>),
    Deliver(Key, Vec<u8>),
    LookUp(String),
}

/// Stores the notes durably and says whether it did.
pub type Keep<'k> = &'k mut dyn FnMut(&str) -> bool;

struct Asked {
    nonce: Nonce,
    to: SocketAddr,
    /// Asked in the whole house, so the answer comes from another place.
    anywhere: bool,
    at: Millis,
}

struct Path {
    way: Way,
    answered: Millis,
    /// The first question since then that has no answer yet.
    open: Option<Millis>,
}

struct Live {
    keys: LineKeys,
    path: Option<Path>,
    /// The other Home asked from here at that time, while the path was another one.
    newer: Option<(Way, Millis)>,
    asked: VecDeque<Asked>,
    last_round: Option<Millis>,
    last_greeting: Millis,
    /// Since when this line looks for the other Home.
    looking: Millis,
    saved: Option<Millis>,
}

impl Live {
    fn new(secret: &Secret, now: Millis) -> Self {
        Self {
            keys: LineKeys::new(secret),
            path: None,
            newer: None,
            asked: VecDeque::new(),
            last_round: None,
            last_greeting: now,
            looking: now,
            saved: None,
        }
    }
}

#[derive(Default)]
struct Named {
    found: Vec<IpAddr>,
    asked: Option<Millis>,
}

/// Where this computer is in its own house.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Local {
    pub addresses: Vec<IpAddr>,
    pub everybody: Vec<Ipv4Addr>,
}

pub struct Engine {
    own: Key,
    notes: Notes,
    /// The tag of each line in the notes, in their order.
    tags: Vec<Tag>,
    live: HashMap<Tag, Live>,
    local: Local,
    names: HashMap<String, Named>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Question {
    List {},
    Make { name: String, outside: String },
    Show { id: String },
    Add { name: String, text: String },
    Remove { id: String },
}

/// Why a question is refused. Home has the sentence for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    Question,
    Name,
    Outside,
    Text,
    Own,
    Known,
    Full,
    Gone,
    NotSaved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    /// Nobody has used the address yet.
    Waiting,
    /// The other Home has never answered.
    Searching,
    Connected,
    /// It answered before, and does not now.
    Away,
    Taken,
    Ended,
}

#[derive(Serialize)]
struct Shown {
    id: String,
    name: String,
    state: State,
}

#[derive(Serialize)]
struct Answer {
    port: u16,
    outside: String,
    lines: Vec<Shown>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    // Without randomness there is no secret, and the caller ends this call.
    getrandom::getrandom(&mut bytes).expect("the system gives random bytes");
    bytes
}

fn name_of(text: &str) -> Result<String, Refusal> {
    let text = text.trim();
    let fine =
        !text.is_empty() && text.chars().count() <= MAX_NAME && !text.chars().any(char::is_control);
    fine.then(|| text.to_owned()).ok_or(Refusal::Name)
}

fn id_of(tag: &Tag) -> String {
    tag.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The place of a number. A name has none until it is looked up.
fn number_of(place: &str) -> Option<SocketAddr> {
    let (host, port) = split_place(place, None)?;
    Some(SocketAddr::new(host.parse().ok()?, port))
}

/// Which kind of private number this is. Two computers with the same kind may be
/// in one house, or on one private line.
fn private(ip: IpAddr) -> Option<u8> {
    match ip {
        IpAddr::V4(ip) => match ip.octets() {
            [10, ..] => Some(1),
            [172, 16..=31, ..] => Some(2),
            [192, 168, ..] => Some(3),
            [100, 64..=127, ..] => Some(4),
            _ => None,
        },
        IpAddr::V6(ip) => (ip.segments()[0] & 0xfe00 == 0xfc00).then_some(5),
    }
}

/// The older number inside a newer one. A router between the two kinds passes on
/// what is sent there.
fn older_inside(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let (high, low) = match ip.segments() {
        [0x64, 0xff9b, 0 | 1, 0, 0, 0, high, low] | [0x2002, high, low, ..] => (high, low),
        _ => return None,
    };
    Some(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)))
}

/// Numbers that no Home gives as its own: of one cable alone, of no computer, and a
/// number of a house in another form.
fn of_nobody(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_link_local() || matches!(ip.octets()[0], 0 | 240..),
        IpAddr::V6(ip) => {
            let hidden = |ip: Ipv4Addr| {
                let (any, to) = (IpAddr::V4(ip), SocketAddr::from((ip, 1)));
                ip.is_loopback() || private(any).is_some() || of_nobody(any) || !may_ask(&to)
            };
            let written_as_newer = ip.to_ipv4().is_some() && !ip.is_loopback();
            ip.is_unicast_link_local() || written_as_newer || older_inside(ip).is_some_and(hidden)
        }
    }
}

impl Local {
    /// This computer itself.
    fn is_here(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.addresses.contains(&ip)
    }

    /// In a house or on a private line, where other things listen than Homes.
    fn is_near(&self, ip: IpAddr) -> bool {
        let beside = |own: &IpAddr| match (own, ip) {
            (IpAddr::V4(own), IpAddr::V4(ip)) => own.octets()[..3] == ip.octets()[..3],
            (IpAddr::V6(own), IpAddr::V6(ip)) => own.segments()[..4] == ip.segments()[..4],
            _ => false,
        };
        private(ip).is_some() || self.is_here(ip) || self.addresses.iter().any(beside)
    }
}

fn may_ask(to: &SocketAddr) -> bool {
    let everybody = matches!(to.ip(), IpAddr::V4(ip) if ip.is_broadcast());
    to.port() != 0 && !to.ip().is_unspecified() && !to.ip().is_multicast() && !everybody
}

impl Engine {
    pub fn new(own: Key, notes: Notes, now: Millis) -> Self {
        let mut engine = Self {
            own,
            notes,
            tags: Vec::new(),
            live: HashMap::new(),
            local: Local::default(),
            names: HashMap::new(),
        };
        engine.follow_notes(now);
        engine
    }

    fn follow_notes(&mut self, now: Millis) {
        let mut before = std::mem::take(&mut self.live);
        self.tags.clear();
        for line in &self.notes.lines {
            let fresh = Live::new(&line.secret, now);
            let mut live = before.remove(&fresh.keys.tag).unwrap_or(fresh);
            if line.end.is_some() {
                live.path = None;
                live.asked.clear();
            }
            self.tags.push(live.keys.tag);
            self.live.insert(live.keys.tag, live);
        }
        let mut keep = HashSet::new();
        for line in &self.notes.lines {
            if line.end.is_some() {
                continue;
            }
            for place in line.places() {
                let Some((host, _)) = split_place(place, None) else {
                    continue;
                };
                if host.parse::<IpAddr>().is_err() {
                    keep.insert(host);
                }
            }
        }
        self.names.retain(|name, _| keep.contains(name));
    }

    /// Change the notes, if Home stores them. Otherwise nothing changes.
    fn change(&mut self, now: Millis, keep: Keep<'_>, act: impl FnOnce(&mut Notes)) -> bool {
        let mut next = self.notes.clone();
        act(&mut next);
        if !keep(&next.write()) {
            return false;
        }
        self.notes = next;
        self.follow_notes(now);
        true
    }

    fn find(&self, tag: &Tag) -> Option<usize> {
        self.tags.iter().position(|known| known == tag)
    }

    /// Where the other Home may look for this one.
    fn own_places(&self) -> Vec<String> {
        let port = self.notes.port;
        let outside = split_place(&self.notes.outside, Some(port));
        let outside = outside.map(|(host, port)| join_place(&host, port));
        let own = self.local.addresses.iter();
        let own = own.map(|ip| join_place(&ip.to_string(), port));
        outside.into_iter().chain(own).take(MAX_PLACES).collect()
    }

    /// Whether one other computer can be at this place at all.
    fn is_place(&self, to: &SocketAddr) -> bool {
        let (ip, local) = (to.ip(), &self.local);
        let everybody = matches!(ip, IpAddr::V4(ip) if local.everybody.contains(&ip));
        let this_home = local.is_here(ip) && to.port() == self.notes.port;
        may_ask(to) && !of_nobody(ip) && !everybody && !this_home
    }

    /// Whether this Home greets a place at which the other Home has not answered
    /// yet. `text`: it stands in the text that this owner put in. Otherwise only
    /// the other Home says so, and it can name what it likes.
    ///
    /// Elsewhere any port counts, for a router has its own. Near this computer only
    /// the port of a Home does, and never everybody at once. The other Home alone
    /// names no place on this computer, and none of a private kind that this
    /// computer does not have itself.
    fn may_greet(&self, to: &SocketAddr, text: bool) -> bool {
        let (ip, local) = (to.ip(), &self.local);
        if !self.is_place(to) {
            return false;
        }
        if !local.is_near(ip) {
            return true;
        }
        let known = match private(ip) {
            Some(kind) => local
                .addresses
                .iter()
                .any(|own| private(*own) == Some(kind)),
            None => true,
        };
        let fine = match local.is_here(ip) {
            // Two Homes can share a computer.
            true => text,
            false => text || known,
        };
        fine && HOME_PORTS.contains(&to.port())
    }

    /// The way as it still is: this computer may have lost that address, and a
    /// packet to everybody in the house came to no address of its own.
    fn now_by(&self, way: Way) -> Way {
        let own = |ip: &IpAddr| ip.is_loopback() || self.local.addresses.contains(ip);
        Way {
            by: way.by.filter(own),
            ..way
        }
    }

    /// This computer has moved, so every line looks again at once.
    pub fn set_local(&mut self, now: Millis, local: Local) {
        if self.local != local {
            self.local = local;
            for live in self.live.values_mut() {
                live.looking = now;
                live.last_round = None;
            }
        }
    }

    fn still_named(&self, name: &str) -> bool {
        self.notes.lines.iter().any(|line| {
            line.end.is_none()
                && line
                    .places()
                    .any(|place| split_place(place, None).is_some_and(|(host, _)| host == name))
        })
    }

    pub fn looked_up(&mut self, now: Millis, name: &str, found: Vec<IpAddr>) {
        if !self.still_named(name) {
            return;
        }
        let named = self.names.entry(name.to_owned()).or_default();
        // A look that failed is not a computer that is gone.
        if !found.is_empty() && named.found != found {
            named.found = found;
            for live in self.live.values_mut() {
                if live.path.is_none() {
                    live.last_round = None;
                    live.looking = now;
                }
            }
        }
    }

    fn greet(&mut self, tag: &Tag, now: Millis, way: Way, anywhere: bool) -> Effect {
        let way = self.now_by(way);
        let nonce = random();
        let body = Greeting {
            key: self.own,
            nonce,
            places: self.own_places(),
        };
        let side = self.notes.lines[self.find(tag).expect("a live line has notes")].side();
        let live = self.live.get_mut(tag).expect("the caller found it");
        if live.asked.len() == MAX_ASKED {
            live.asked.pop_front();
        }
        live.asked.push_back(Asked {
            nonce,
            to: way.to,
            anywhere,
            at: now,
        });
        Effect::Send(way, live.keys.seal(side, Kind::Hello, &body.write()))
    }

    /// Ask at every place where the other Home may be.
    fn round(&mut self, tag: &Tag, now: Millis, effects: &mut Vec<Effect>) {
        let Some(at) = self.find(tag) else { return };
        let line = &self.notes.lines[at];
        let fresh = |(way, at): &(Way, Millis)| now - at < NEWER && self.may_greet(&way.to, true);
        let newer = self.live[tag].newer.filter(fresh).map(|(way, _)| way);
        // In the order in which they count, if there are too many.
        let mut asked: Vec<(SocketAddr, bool)> =
            newer.map(|way| (way.to, false)).into_iter().collect();
        let heard = line.heard.as_deref().and_then(number_of);
        let heard = heard.filter(|to| self.is_place(to));
        asked.extend(heard.map(|to| (to, false)));
        // In one house a computer gets a new number now and then. Its port stays, and
        // the other Home has answered from this one.
        let other = |port: &u16| *port != self.notes.port;
        if let Some(port) = line.house_port.filter(other) {
            let everybody = self.local.everybody.iter();
            asked.extend(everybody.map(|all| (SocketAddr::from((*all, port)), true)));
        }
        let mut names = Vec::new();
        for (places, text) in [(&line.given, true), (&line.seen, false)] {
            let numbers = places.iter().filter_map(|place| number_of(place));
            let numbers = numbers.filter(|to| self.may_greet(to, text));
            asked.extend(numbers.map(|to| (to, false)));
            // A Home has one name at most.
            let mut named = places.iter().filter(|place| number_of(place).is_none());
            let name = named.find_map(|place| split_place(place, None));
            names.extend(name.map(|(host, port)| (host, port, text)));
        }
        for (host, port, text) in names {
            let named = self.names.entry(host.clone()).or_default();
            if named.asked.is_none_or(|at| now - at >= NAMED) {
                named.asked = Some(now);
                effects.push(Effect::LookUp(host));
            }
            let found = named.found.clone().into_iter();
            let found = found.map(|ip| SocketAddr::new(ip, port));
            let found = found.filter(|to| self.may_greet(to, text));
            asked.extend(found.map(|to| (to, false)));
        }
        let mut once = HashSet::new();
        asked.retain(|one| once.insert(*one));
        for (to, anywhere) in asked.into_iter().take(MAX_ASKED / 2) {
            let way = newer.filter(|way| way.to == to && !anywhere);
            effects.push(self.greet(tag, now, way.unwrap_or(to.into()), anywhere));
        }
        let live = self.live.get_mut(tag).expect("found above");
        live.last_round = Some(now);
    }

    fn lines(&self) -> impl Iterator<Item = (&Tag, &Line)> {
        self.tags.iter().zip(&self.notes.lines)
    }

    /// The lines whose other Home is known.
    fn in_use(&self) -> Vec<Tag> {
        let used = |(_, line): &(&Tag, &Line)| line.end.is_none() && line.peer.is_some();
        self.lines().filter(used).map(|(tag, _)| *tag).collect()
    }

    /// Call this about twice a second.
    pub fn tick(&mut self, now: Millis) -> Vec<Effect> {
        let mut effects = Vec::new();
        for tag in self.in_use() {
            let live = self.live.get_mut(&tag).expect("a line in the notes lives");
            live.asked.retain(|asked| now - asked.at < LOST);
            let silent = live.path.as_ref().map(|path| {
                (
                    path.way,
                    path.open.map(|open| now - open),
                    now - path.answered,
                )
            });
            let since = now - live.looking;
            let pause = match since {
                0..30_000 => AGAIN,
                30_000..300_000 => 5 * AGAIN,
                _ => 20 * AGAIN,
            };
            let due = live.last_round.is_none_or(|at| now - at >= pause);
            match silent {
                Some((_, Some(silent), _)) if silent >= LOST => {
                    live.path = None;
                    live.looking = now;
                    self.round(&tag, now, &mut effects);
                }
                Some((way, open, answered)) => {
                    let ask = match open {
                        Some(_) => now - live.last_greeting >= AGAIN,
                        None => answered >= GREET,
                    };
                    if ask {
                        live.last_greeting = now;
                        let path = live.path.as_mut().expect("it has a path");
                        path.open = path.open.or(Some(now));
                        effects.push(self.greet(&tag, now, way, false));
                        if open.is_some_and(|silent| silent >= DOUBT) {
                            self.round(&tag, now, &mut effects);
                        }
                    }
                }
                None if due => self.round(&tag, now, &mut effects),
                None => {}
            }
        }
        effects
    }

    /// Home wants this packet at that Home. Without a line it is lost, as a
    /// packet may be, and Home sends it again.
    pub fn send(&mut self, now: Millis, peer: &Key, packet: &[u8]) -> Vec<Effect> {
        let to_peer =
            |(_, line): &(&Tag, &Line)| line.end.is_none() && line.peer == Some(Peer(*peer));
        let lines = self.lines().filter(to_peer);
        let lines: Vec<_> = lines.map(|(tag, line)| (*tag, line.side())).collect();
        let best = lines
            .iter()
            .filter_map(|(tag, side)| {
                let live = self.live.get(tag)?;
                live.path.as_ref().map(|path| (live, path, side))
            })
            .max_by_key(|(_, path, _)| path.answered);
        if let Some((live, path, side)) = best {
            return vec![Effect::Send(
                self.now_by(path.way),
                live.keys.seal(*side, Kind::Data, packet),
            )];
        }
        let mut effects = Vec::new();
        for (tag, _) in lines {
            let live = self.live.get_mut(&tag).expect("a line in the notes lives");
            live.looking = now;
            if live.last_round.is_none_or(|at| now - at >= AGAIN) {
                self.round(&tag, now, &mut effects);
            }
        }
        effects
    }

    pub fn receive(
        &mut self,
        now: Millis,
        from: impl Into<Way>,
        packet: &[u8],
        keep: Keep<'_>,
    ) -> Vec<Effect> {
        self.received(now, from.into(), packet, keep)
            .unwrap_or_default()
    }

    fn received(
        &mut self,
        now: Millis,
        from: Way,
        packet: &[u8],
        keep: Keep<'_>,
    ) -> Option<Vec<Effect>> {
        let tag = tag_of(packet)?;
        let live = self.live.get(&tag)?;
        let at = self.find(&tag)?;
        let line = &self.notes.lines[at];
        let side = line.side();
        let (kind, body) = live.keys.open(side.other(), packet)?;
        let back = self.now_by(from);
        let say = |kind, body: &[u8]| Effect::Send(back, live.keys.seal(side, kind, body));
        if line.end.is_some() && kind != Kind::Hello {
            return None;
        }
        match kind {
            Kind::Data => {
                let peer = line.peer?.0;
                (!body.is_empty()).then(|| vec![Effect::Deliver(peer, body.into_owned())])
            }
            Kind::Hello => {
                let hello = Greeting::read(&body)?;
                if hello.key == self.own || !self.is_place(&from.to) {
                    return None;
                }
                match line.end {
                    Some(End::Removed) => return Some(vec![say(Kind::Ended, &hello.nonce)]),
                    Some(_) => return None,
                    None => {}
                }
                if line.peer.is_some_and(|peer| peer.0 != hello.key) {
                    let taken = side == Side::Maker;
                    return taken.then(|| vec![say(Kind::Taken, &hello.nonce)]);
                }
                let answer = Greeting {
                    key: self.own,
                    nonce: hello.nonce,
                    places: self.own_places(),
                };
                let mut effects = vec![say(Kind::Answer, &answer.write())];
                let path = live.path.as_ref().map(|path| path.way);
                // It may have moved. Its old place gets a question, and time to answer it.
                let ask = path.unwrap_or(from);
                let asked = |asked: &Asked| asked.to == ask.to && now - asked.at < AGAIN;
                let asked = live.asked.iter().any(asked);
                let live = self.live.get_mut(&tag)?;
                if path.is_none_or(|path| path.to != from.to) {
                    live.newer = Some((from, now));
                    if let Some(path) = &mut live.path {
                        path.open = path.open.or(Some(now));
                    }
                    if !asked {
                        effects.push(self.greet(&tag, now, ask, false));
                    }
                }
                Some(effects)
            }
            Kind::Answer => {
                let answer = Greeting::read(&body)?;
                self.take_question(&tag, &answer.nonce, from.to)?;
                self.answered(&tag, now, from, answer, keep);
                None
            }
            Kind::Taken | Kind::Ended => {
                self.take_question(&tag, body[..].try_into().ok()?, from.to)?;
                let end = match (kind, side) {
                    (Kind::Taken, Side::Guest) => End::Taken,
                    (Kind::Ended, _) => End::Ended,
                    _ => return None,
                };
                self.change(now, keep, |notes| notes.lines[at].end = Some(end));
                None
            }
        }
    }

    /// The question that this answer fits. It fits once. One that went to everybody in
    /// the house is answered from the port that was asked, whoever answers.
    fn take_question(&mut self, tag: &Tag, nonce: &Nonce, from: SocketAddr) -> Option<()> {
        let there = |asked: &Asked| match asked.anywhere {
            true => asked.to.port() == from.port() && self.is_place(&from),
            false => asked.to == from,
        };
        let asked = &self.live.get(tag)?.asked;
        let at = asked
            .iter()
            .position(|asked| asked.nonce == *nonce && there(asked))?;
        self.live.get_mut(tag)?.asked.remove(at).map(|_| ())
    }

    fn answered(&mut self, tag: &Tag, now: Millis, from: Way, answer: Greeting, keep: Keep<'_>) {
        let Some(at) = self.find(tag) else { return };
        let line = &self.notes.lines[at];
        let peer = Some(Peer(answer.key));
        if answer.key == self.own || (line.peer.is_some() && line.peer != peer) {
            return;
        }
        let mut seen = answer.places;
        let here = join_place(&from.to.ip().to_string(), from.to.port());
        let heard = Some(here.clone());
        let (ip, port) = (from.to.ip(), from.to.port());
        let in_house = self.local.is_near(ip) && !self.local.is_here(ip);
        let house_port = (in_house && HOME_PORTS.contains(&port)).then_some(port);
        let house_port = house_port.or(line.house_port);
        if !seen.contains(&here) {
            seen.truncate(MAX_PLACES - 1);
            seen.push(here);
        }
        let first = line.peer.is_none() || line.seen.is_empty();
        let other = line.seen != seen || line.heard != heard || line.house_port != house_port;
        let saved = self.live[tag].saved;
        if first || (other && saved.is_none_or(|at| now - at >= SAVE)) {
            let stored = self.change(now, keep, |notes| {
                notes.lines[at].peer = peer;
                notes.lines[at].seen = seen;
                notes.lines[at].heard = heard;
                notes.lines[at].house_port = house_port;
            });
            // Whose line this is must be on disk before the line is used.
            if first && !stored {
                return;
            }
            self.live.get_mut(tag).expect("it lives").saved = Some(now);
        }
        let live = self.live.get_mut(tag).expect("it lives");
        let stays = live.path.as_ref().is_some_and(|path| {
            path.way.to != from.to && path.open.is_none_or(|open| now - open < DOUBT)
        });
        if !stays {
            live.path = Some(Path {
                way: from,
                answered: now,
                open: None,
            });
        }
    }

    /// Answer a question of Home. Both are JSON.
    pub fn ask(&mut self, now: Millis, question: &str, keep: Keep<'_>) -> (String, Vec<Effect>) {
        let mut effects = Vec::new();
        let said = match self.answer(now, question, keep, &mut effects) {
            Ok(answer) => serde_json::to_string(&answer),
            Err(refusal) => serde_json::to_string(&serde_json::json!({ "error": refusal })),
        };
        (said.expect("an answer is plain values"), effects)
    }

    fn answer(
        &mut self,
        now: Millis,
        question: &str,
        keep: Keep<'_>,
        effects: &mut Vec<Effect>,
    ) -> Result<Answer, Refusal> {
        let question = serde_json::from_str(question).map_err(|_| Refusal::Question)?;
        let mut address = None;
        match question {
            Question::List {} => {}
            Question::Show { id } => {
                let at = self.by_id(&id)?;
                let line = &self.notes.lines[at];
                let unused = line.maker && line.peer.is_none();
                address = Some(unused.then_some(at).ok_or(Refusal::Gone)?);
            }
            Question::Make { name, outside } => {
                let (name, outside) = (name_of(&name)?, outside.trim().to_owned());
                if !outside.is_empty() && split_place(&outside, Some(self.notes.port)).is_none() {
                    return Err(Refusal::Outside);
                }
                self.room()?;
                let line = Line {
                    name,
                    secret: random(),
                    maker: true,
                    peer: None,
                    given: Vec::new(),
                    seen: Vec::new(),
                    heard: None,
                    house_port: None,
                    end: None,
                    more: More::new(),
                };
                let stored = self.change(now, keep, |notes| {
                    notes.outside = outside;
                    notes.lines.push(line);
                });
                stored.then_some(()).ok_or(Refusal::NotSaved)?;
                address = Some(self.notes.lines.len() - 1);
            }
            Question::Add { name, text } => {
                let name = name_of(&name)?;
                let address = Address::read(&text).ok_or(Refusal::Text)?;
                if address.key == self.own {
                    return Err(Refusal::Own);
                }
                let tag = LineKeys::new(&address.secret).tag;
                let before = self.find(&tag);
                if before.is_some_and(|at| self.notes.lines[at].end != Some(End::Removed)) {
                    return Err(Refusal::Known);
                }
                self.room()?;
                let line = Line {
                    name,
                    secret: address.secret,
                    maker: false,
                    peer: Some(Peer(address.key)),
                    given: address.places,
                    seen: Vec::new(),
                    heard: None,
                    house_port: None,
                    end: None,
                    more: More::new(),
                };
                let stored = self.change(now, keep, |notes| {
                    notes
                        .lines
                        .retain(|old| LineKeys::new(&old.secret).tag != tag);
                    notes.lines.push(line);
                });
                stored.then_some(()).ok_or(Refusal::NotSaved)?;
                self.round(&tag, now, effects);
            }
            Question::Remove { id } => {
                let at = self.by_id(&id)?;
                let stored = self.change(now, keep, |notes| {
                    let mut line = notes.lines.remove(at);
                    line.end = Some(End::Removed);
                    line.name.clear();
                    line.given.clear();
                    line.seen.clear();
                    (line.heard, line.house_port) = (None, None);
                    // The end of the list is the newest removal.
                    notes.lines.push(line);
                    let gone = |line: &Line| line.end == Some(End::Removed);
                    if notes.lines.iter().filter(|line| gone(line)).count() > MAX_REMOVED {
                        let oldest = notes.lines.iter().position(gone).expect("there is one");
                        notes.lines.remove(oldest);
                    }
                });
                stored.then_some(()).ok_or(Refusal::NotSaved)?;
            }
        }
        Ok(Answer {
            port: self.notes.port,
            outside: self.notes.outside.clone(),
            lines: self.shown(),
            line_id: address.map(|at| id_of(&self.tags[at])),
            text: address.map(|at| self.text_of(at)),
        })
    }

    fn room(&self) -> Result<(), Refusal> {
        let here = |line: &&Line| line.end != Some(End::Removed);
        let lines = self.notes.lines.iter().filter(here).count();
        (lines < MAX_LINES).then_some(()).ok_or(Refusal::Full)
    }

    fn by_id(&self, id: &str) -> Result<usize, Refusal> {
        let shown = |(tag, line): (&Tag, &Line)| line.end != Some(End::Removed) && id_of(tag) == id;
        self.lines().position(shown).ok_or(Refusal::Gone)
    }

    /// The text for the other owner, with where this computer is now.
    fn text_of(&self, at: usize) -> String {
        Address {
            key: self.own,
            secret: self.notes.lines[at].secret,
            places: self.own_places(),
        }
        .write()
    }

    fn shown(&self) -> Vec<Shown> {
        let mut shown = Vec::new();
        for (tag, line) in self.lines() {
            let state = match (line.end, line.peer) {
                (Some(End::Removed), _) => continue,
                (Some(End::Taken), _) => State::Taken,
                (Some(End::Ended), _) => State::Ended,
                (None, None) => State::Waiting,
                (None, Some(_)) if self.live[tag].path.is_some() => State::Connected,
                (None, Some(_)) if line.seen.is_empty() => State::Searching,
                (None, Some(_)) => State::Away,
            };
            shown.push(Shown {
                id: id_of(tag),
                name: line.name.clone(),
                state,
            });
        }
        shown
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
