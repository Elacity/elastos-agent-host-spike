//! What goes over the line, and the text that one owner gives to the other.
//!
//! Every packet starts with 24 bytes: its kind, the first bytes of the line's
//! tag, and a check that only the two Homes with the line's secret can make.
//! Home sealed what a data packet carries, and proves its sender itself; the
//! check here keeps strangers from using or moving a line. A greeting says whose
//! Home it is and where, so it is encrypted: who carries the packets sees two
//! computers, and not whose they are.
use aes_gcm::aead::Aead as _;
use aes_gcm::{Aes256Gcm, KeyInit as _};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

pub type Key = [u8; 32];
pub type Secret = [u8; 32];
pub type Tag = [u8; 7];
pub type Nonce = [u8; 16];

/// With 1200 bytes of Home and the largest header below it, a packet still
/// fits the 1280 bytes that every line of today passes.
pub const HEAD: usize = 24;
pub const MAX_PLACES: usize = 8;
const MAX_PLACE: usize = 120;
const MAX_TEXT: usize = 4096;
/// The random start of an encrypted greeting.
const START: usize = 12;
const PREFIX: &str = "direct-line:";
const FORM: u8 = 1;

/// Who made the line's address. The two ends use different keys, so a packet
/// that is thrown back at its sender is no packet of the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Maker,
    Guest,
}

impl Side {
    pub fn other(self) -> Self {
        match self {
            Self::Maker => Self::Guest,
            Self::Guest => Self::Maker,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A packet of Home.
    Data = 1,
    /// "Are you there?", with a question that only a fresh answer fits.
    Hello = 2,
    Answer = 3,
    /// The address belongs to another Home already.
    Taken = 4,
    /// The owner at the other end removed this line.
    Ended = 5,
}

impl Kind {
    fn greets(self) -> bool {
        matches!(self, Self::Hello | Self::Answer)
    }

    fn of(byte: u8) -> Option<Self> {
        [
            Self::Data,
            Self::Hello,
            Self::Answer,
            Self::Taken,
            Self::Ended,
        ]
        .into_iter()
        .find(|kind| *kind as u8 == byte)
    }
}

fn keyed(secret: &[u8], parts: &[&[u8]]) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("any length is a key");
    for part in parts {
        mac.update(part);
    }
    mac
}

fn derived(secret: &Secret, use_of: &[u8]) -> Secret {
    keyed(secret, &[b"elastos.direct-line/v1/", use_of])
        .finalize()
        .into_bytes()
        .into()
}

/// The values that a line's secret gives.
#[derive(Clone)]
pub struct LineKeys {
    pub tag: Tag,
    maker: Secret,
    guest: Secret,
    maker_greets: Secret,
    guest_greets: Secret,
}

impl LineKeys {
    pub fn new(secret: &Secret) -> Self {
        let mut tag = [0; 7];
        tag.copy_from_slice(&derived(secret, b"tag")[..7]);
        Self {
            tag,
            maker: derived(secret, b"maker"),
            guest: derived(secret, b"guest"),
            maker_greets: derived(secret, b"maker greets"),
            guest_greets: derived(secret, b"guest greets"),
        }
    }

    fn of(&self, side: Side) -> &Secret {
        match side {
            Side::Maker => &self.maker,
            Side::Guest => &self.guest,
        }
    }

    fn greeting(&self, side: Side) -> Aes256Gcm {
        Aes256Gcm::new(match side {
            Side::Maker => (&self.maker_greets).into(),
            Side::Guest => (&self.guest_greets).into(),
        })
    }

    pub fn seal(&self, from: Side, kind: Kind, body: &[u8]) -> Vec<u8> {
        let hidden = kind.greets().then(|| {
            let mut out = vec![0; START];
            // Without randomness nothing is hidden, and the caller ends this call.
            getrandom::getrandom(&mut out).expect("the system gives random bytes");
            let body = self.greeting(from).encrypt(out[..].into(), body);
            out.extend(body.expect("a greeting is short"));
            out
        });
        let body = hidden.as_deref().unwrap_or(body);
        let mut packet = Vec::with_capacity(HEAD + body.len());
        packet.push(kind as u8);
        packet.extend_from_slice(&self.tag);
        let check = keyed(self.of(from), &[&packet, body])
            .finalize()
            .into_bytes();
        packet.extend_from_slice(&check[..16]);
        packet.extend_from_slice(body);
        packet
    }

    /// The kind and the body of a packet that `from` made with this secret.
    pub fn open<'p>(&self, from: Side, packet: &'p [u8]) -> Option<(Kind, Cow<'p, [u8]>)> {
        let (head, body) = packet.split_at_checked(HEAD)?;
        let kind = Kind::of(head[0])?;
        keyed(self.of(from), &[&head[..8], body])
            .verify_truncated_left(&head[8..])
            .ok()?;
        if !kind.greets() {
            return Some((kind, body.into()));
        }
        let (start, body) = body.split_at_checked(START)?;
        let body = self.greeting(from).decrypt(start.into(), body).ok()?;
        Some((kind, body.into()))
    }
}

pub fn tag_of(packet: &[u8]) -> Option<Tag> {
    packet.get(..HEAD)?[1..8].try_into().ok()
}

/// What `Hello` and `Answer` say: whose Home it is, the question, and where
/// that Home can be found.
#[derive(Debug, PartialEq, Eq)]
pub struct Greeting {
    pub key: Key,
    pub nonce: Nonce,
    pub places: Vec<String>,
}

impl Greeting {
    pub fn write(&self) -> Vec<u8> {
        let mut out = self.key.to_vec();
        out.extend_from_slice(&self.nonce);
        write_places(&self.places, &mut out);
        out
    }

    pub fn read(body: &[u8]) -> Option<Self> {
        let (key, rest) = body.split_first_chunk::<32>()?;
        let (nonce, rest) = rest.split_first_chunk::<16>()?;
        Some(Self {
            key: *key,
            nonce: *nonce,
            places: read_places(rest)?,
        })
    }
}

fn write_places(places: &[String], out: &mut Vec<u8>) {
    let places = places.iter().filter(|place| place.len() <= MAX_PLACE);
    let places: Vec<_> = places.take(MAX_PLACES).collect();
    out.push(places.len() as u8);
    for place in places {
        out.push(place.len() as u8);
        out.extend_from_slice(place.as_bytes());
    }
}

fn read_places(bytes: &[u8]) -> Option<Vec<String>> {
    let (count, mut rest) = bytes.split_first()?;
    let mut places = Vec::new();
    for _ in 0..*count {
        let (length, after) = rest.split_first()?;
        let (place, after) = after.split_at_checked(usize::from(*length))?;
        rest = after;
        let place = std::str::from_utf8(place).ok()?;
        places.push(split_place(place, None).map(|_| place.to_owned())?);
    }
    (rest.is_empty() && places.len() <= MAX_PLACES).then_some(places)
}

/// `host:port`, `[v6]:port`, or a host alone when there is a `usual` port.
pub fn split_place(place: &str, usual: Option<u16>) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = place.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after {
            "" => usual?,
            _ => after.strip_prefix(':')?.parse().ok()?,
        };
        host.parse::<std::net::Ipv6Addr>().ok()?;
        (host, port)
    } else if place.parse::<std::net::Ipv6Addr>().is_ok() {
        (place, usual?)
    } else {
        let (host, port) = match place.split_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (place, usual?),
        };
        let part = |part: &str| {
            (1..=63).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        if !host.split('.').all(part) {
            return None;
        }
        (host, port)
    };
    (port != 0 && host.len() <= 100).then(|| (host.to_owned(), port))
}

pub fn join_place(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// What one owner gives to one other owner, once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub key: Key,
    pub secret: Secret,
    pub places: Vec<String>,
}

impl Address {
    pub fn write(&self) -> String {
        let mut bytes = vec![FORM];
        bytes.extend_from_slice(&self.key);
        bytes.extend_from_slice(&self.secret);
        write_places(&self.places, &mut bytes);
        let check = Sha256::digest(&bytes);
        bytes.extend_from_slice(&check[..4]);
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    /// A mail or a chat may have broken the text into lines, so spaces and
    /// line ends inside it do not count.
    pub fn read(text: &str) -> Option<Self> {
        if text.len() > MAX_TEXT {
            return None;
        }
        let text: String = text.split_whitespace().collect();
        let bytes = URL_SAFE_NO_PAD.decode(text.strip_prefix(PREFIX)?).ok()?;
        let (bytes, check) = bytes.split_last_chunk::<4>()?;
        if Sha256::digest(bytes)[..4] != check[..] {
            return None;
        }
        let rest = bytes.strip_prefix(&[FORM])?;
        let (key, rest) = rest.split_first_chunk::<32>()?;
        let (secret, rest) = rest.split_first_chunk::<32>()?;
        Some(Self {
            key: *key,
            secret: *secret,
            places: read_places(rest)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_opens_only_with_its_secret_and_from_its_side() {
        let line = LineKeys::new(&[1; 32]);
        let packet = line.seal(Side::Maker, Kind::Data, b"sealed by Home");
        assert_eq!(packet.len(), HEAD + 14);
        assert_eq!(tag_of(&packet), Some(line.tag));
        assert_eq!(
            line.open(Side::Maker, &packet),
            Some((Kind::Data, b"sealed by Home"[..].into()))
        );
        assert_eq!(line.open(Side::Guest, &packet), None, "thrown back");
        assert_eq!(LineKeys::new(&[2; 32]).open(Side::Maker, &packet), None);
        for at in 0..packet.len() {
            let mut changed = packet.clone();
            changed[at] ^= 1;
            // The tag only finds the line; `open` checks every byte.
            assert_eq!(line.open(Side::Maker, &changed), None, "byte {at}");
        }
        for length in 0..HEAD {
            assert_eq!(line.open(Side::Maker, &packet[..length]), None);
        }
    }

    #[test]
    fn who_is_on_a_line_stands_in_no_packet() {
        let line = LineKeys::new(&[1; 32]);
        let greeting = Greeting {
            key: [7; 32],
            nonce: [2; 16],
            places: vec!["192.168.42.20:23456".into()],
        };
        let body = greeting.write();
        for kind in [Kind::Hello, Kind::Answer] {
            let packet = line.seal(Side::Guest, kind, &body);
            let shows = |part: &[u8]| packet.windows(part.len()).any(|seen| seen == part);
            assert!(!shows(&[7; 8]), "the key of a Home");
            assert!(!shows(b"192.168"), "its place in the house");
            // The same words look different each time.
            assert_ne!(packet[HEAD..], line.seal(Side::Guest, kind, &body)[HEAD..]);
            let (opened, read) = line.open(Side::Guest, &packet).unwrap();
            assert_eq!(opened, kind);
            assert_eq!(Greeting::read(&read).as_ref(), Some(&greeting));
        }
    }

    #[test]
    fn a_full_packet_of_home_fits_everywhere() {
        let packet = LineKeys::new(&[1; 32]).seal(Side::Guest, Kind::Data, &[0; 1200]);
        assert!(packet.len() + 40 + 8 <= 1280);
    }

    #[test]
    fn an_address_survives_a_broken_line_and_nothing_else() {
        let address = Address {
            key: [3; 32],
            secret: [4; 32],
            places: vec!["192.168.42.20:23456".into(), "[2001:db8::7]:23456".into()],
        };
        let text = address.write();
        assert_eq!(Address::read(&text), Some(address.clone()));
        let (one, two) = text.split_at(60);
        assert_eq!(
            Address::read(&format!("  {one}\r\n {two}\n")),
            Some(address)
        );
        for wrong in [
            &text[..text.len() - 1],
            &text[1..],
            "",
            "direct-line:",
            "https://example.org",
            &text.replacen('A', "B", 1),
        ] {
            assert_eq!(Address::read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_place_is_a_host_and_a_port_and_nothing_else() {
        let place = |text| split_place(text, Some(7)).map(|(host, port)| join_place(&host, port));
        for (text, whole) in [
            ("home.example.org", "home.example.org:7"),
            ("home.example.org:4711", "home.example.org:4711"),
            ("203.0.113.9", "203.0.113.9:7"),
            ("2001:db8::7", "[2001:db8::7]:7"),
            ("[2001:db8::7]:9", "[2001:db8::7]:9"),
        ] {
            assert_eq!(place(text).as_deref(), Some(whole), "{text}");
        }
        for wrong in [
            "", ":9", "a b", "a..b", "http://a", "a:0", "a:70000", "a:x", "[a]:1", "a/b", "ä",
        ] {
            assert_eq!(place(wrong), None, "{wrong}");
        }
        assert_eq!(split_place("home.example.org", None), None);
    }

    #[test]
    fn a_greeting_with_a_wrong_length_is_none() {
        let greeting = Greeting {
            key: [1; 32],
            nonce: [2; 16],
            places: vec!["a:1".into()],
        };
        let body = greeting.write();
        assert_eq!(Greeting::read(&body), Some(greeting));
        for length in 0..body.len() {
            assert_eq!(Greeting::read(&body[..length]), None);
        }
        assert_eq!(Greeting::read(&[&body[..], b"x"].concat()), None);
        let mut many = body[..48].to_vec();
        many.push(9);
        many.extend(b"\x03a:1".repeat(9));
        assert_eq!(Greeting::read(&many), None);
    }
}
