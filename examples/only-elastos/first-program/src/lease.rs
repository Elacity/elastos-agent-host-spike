//! The messages with which a computer asks the house for an address (DHCP,
//! RFC 2131 and 2132). Only bytes here; `linux/address.rs` sends them.

use std::net::Ipv4Addr;

const COOKIE: [u8; 4] = [99, 130, 83, 99];
const HEAD: usize = 240;
/// Every answer goes to all, because this computer has no address yet.
const TO_ALL: u16 = 0x8000;

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const YES: u8 = 5;
const NO: u8 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub address: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub router: Option<Ipv4Addr>,
    pub names: Vec<Ipv4Addr>,
    /// Who gave it.
    pub server: Ipv4Addr,
    pub seconds: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Offer(Lease),
    Yes(Lease),
    No,
}

fn message(kind: u8, card: [u8; 6], number: u32) -> Vec<u8> {
    let mut bytes = vec![0; HEAD];
    bytes[..4].copy_from_slice(&[1, 1, 6, 0]);
    bytes[4..8].copy_from_slice(&number.to_be_bytes());
    bytes[10..12].copy_from_slice(&TO_ALL.to_be_bytes());
    bytes[28..34].copy_from_slice(&card);
    bytes[236..].copy_from_slice(&COOKIE);
    bytes.extend([53, 1, kind]);
    // What we want to know: mask, router, names, and the time.
    bytes.extend([55, 4, 1, 3, 6, 51]);
    bytes
}

fn finished(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.push(255);
    bytes.resize(bytes.len().max(300), 0);
    bytes
}

/// "Who can give me an address?"
pub fn ask(card: [u8; 6], number: u32) -> Vec<u8> {
    finished(message(DISCOVER, card, number))
}

/// "I take this one." The same words later ask for more time.
pub fn take(card: [u8; 6], number: u32, lease: &Lease) -> Vec<u8> {
    let mut bytes = message(REQUEST, card, number);
    bytes.extend([50, 4]);
    bytes.extend(lease.address.octets());
    bytes.extend([54, 4]);
    bytes.extend(lease.server.octets());
    finished(bytes)
}

/// `None` for every message that is not an answer to ours or is not whole.
pub fn read(bytes: &[u8], card: [u8; 6], number: u32) -> Option<Answer> {
    if bytes.len() < HEAD
        || bytes[0] != 2
        || bytes[4..8] != number.to_be_bytes()
        || bytes[28..34] != card
        || bytes[236..240] != COOKIE
    {
        return None;
    }
    let four = |bytes: &[u8]| {
        <[u8; 4]>::try_from(bytes.get(..4)?)
            .ok()
            .map(Ipv4Addr::from)
    };
    let (mut kind, mut mask, mut router, mut server) = (0, None, None, None);
    let (mut names, mut seconds) = (Vec::new(), 3600);
    let mut rest = &bytes[HEAD..];
    while let [code, after @ ..] = rest {
        match code {
            0 => {
                rest = after;
                continue;
            }
            255 => break,
            _ => {}
        }
        let (length, after) = after.split_first()?;
        let value = after.get(..usize::from(*length))?;
        match code {
            1 => mask = four(value),
            3 => router = four(value),
            6 => names = value.chunks_exact(4).filter_map(four).take(3).collect(),
            51 => seconds = u32::from_be_bytes(value.try_into().ok()?),
            53 => kind = *value.first()?,
            54 => server = four(value),
            _ => {}
        }
        rest = &after[usize::from(*length)..];
    }
    if kind == NO {
        return Some(Answer::No);
    }
    let address = four(&bytes[16..])?;
    if address.is_unspecified()
        || address.is_broadcast()
        || address.is_multicast()
        || address.is_loopback()
    {
        return None;
    }
    let lease = Lease {
        address,
        mask: mask.unwrap_or(Ipv4Addr::new(255, 255, 255, 0)),
        router,
        names,
        server: server?,
        seconds,
    };
    match kind {
        OFFER => Some(Answer::Offer(lease)),
        YES => Some(Answer::Yes(lease)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: [u8; 6] = [2, 0, 0, 1, 2, 3];

    fn answer(kind: u8, more: &[u8]) -> Vec<u8> {
        let mut bytes = message(kind, CARD, 77);
        bytes[0] = 2;
        bytes[16..20].copy_from_slice(&[192, 168, 64, 9]);
        bytes.extend([
            54, 4, 192, 168, 64, 1, 51, 4, 0, 1, 81, 128, 1, 4, 255, 255, 255, 0,
        ]);
        bytes.extend(more);
        bytes.push(255);
        bytes
    }

    #[test]
    fn an_offer_is_read_and_taken() {
        let bytes = answer(
            OFFER,
            &[3, 4, 192, 168, 64, 1, 6, 8, 192, 168, 64, 1, 9, 9, 9, 9],
        );
        let Some(Answer::Offer(lease)) = read(&bytes, CARD, 77) else {
            panic!("no offer")
        };
        assert_eq!(lease.address, Ipv4Addr::new(192, 168, 64, 9));
        assert_eq!(lease.router, Some(Ipv4Addr::new(192, 168, 64, 1)));
        assert_eq!((lease.names.len(), lease.seconds), (2, 86400));
        let taken = take(CARD, 77, &lease);
        assert!(taken
            .windows(6)
            .any(|part| part == [50, 4, 192, 168, 64, 9]));
        assert!(taken
            .windows(6)
            .any(|part| part == [54, 4, 192, 168, 64, 1]));
        assert!(taken.len() >= 300 && ask(CARD, 77).len() >= 300);
        assert!(matches!(
            read(&answer(YES, &[]), CARD, 77),
            Some(Answer::Yes(_))
        ));
        assert_eq!(read(&answer(NO, &[]), CARD, 77), Some(Answer::No));
    }

    #[test]
    fn what_is_not_a_whole_answer_to_us_is_passed_over() {
        let good = answer(OFFER, &[]);
        assert!(read(&good, CARD, 78).is_none(), "another question");
        assert!(read(&good, [9; 6], 77).is_none(), "another computer");
        assert!(read(&ask(CARD, 77), CARD, 77).is_none(), "a question");
        for length in 0..good.len() - 1 {
            read(&good[..length], CARD, 77); // must not panic
        }
        assert!(
            read(&answer(OFFER, &[3, 200, 1]), CARD, 77).is_none(),
            "a word that is cut off"
        );
        assert!(
            read(&answer(OFFER, &[51, 1, 1]), CARD, 77).is_none(),
            "a time that is no time"
        );
        let mut nowhere = good;
        nowhere[16..20].copy_from_slice(&[0; 4]);
        assert!(read(&nowhere, CARD, 77).is_none());
    }
}
