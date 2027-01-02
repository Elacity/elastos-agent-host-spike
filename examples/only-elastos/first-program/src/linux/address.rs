//! Asks the house for an address, and asks again before it runs out.

use super::screen::say;
use super::sys;
use crate::lease::{self, Answer, Lease};
use std::fs;
use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const NAMES: &str = "/run/resolv.conf";
const UP: libc::c_short = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;

// linux/sockios.h
const SET_FLAGS: u32 = 0x8914;
const SET_ADDRESS: u32 = 0x8916;
const SET_MASK: u32 = 0x891c;
const ADD_ROUTE: u32 = 0x890b;
const FILE_EXISTS: i32 = libc::EEXIST;

/// linux/if.h: a name, then 24 bytes that each question reads its own way.
#[repr(C)]
struct Card {
    name: [u8; 16],
    value: [u8; 24],
}

/// linux/route.h, `struct rtentry` on a machine with 64 bits.
#[repr(C)]
struct Route {
    _pad: u64,
    to: [u8; 16],
    by: [u8; 16],
    mask: [u8; 16],
    flags: u16,
    _more: [u16; 3],
    _long: [u64; 2],
    metric: i16,
    device: *const libc::c_char,
    _last: [u64; 3],
}

/// Runs beside Home as long as the box runs. Home opens without an address too.
pub fn keep() {
    thread::spawn(|| {
        if let Err(error) = up("lo") {
            say(&format!("Home cannot be reached: {error}"));
        }
        let cards: Vec<String> = cards();
        for card in &cards {
            let _ = up(card);
        }
        loop {
            for card in &cards {
                hold(card);
            }
            // No house answered. A cable may come later.
            thread::park_timeout(Duration::from_secs(5));
        }
    });
}

fn cards() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir("/sys/class/net")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            fs::read_to_string(entry.path().join("type")).is_ok_and(|kind| kind.trim() == "1")
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Get an address on this card and keep it. Returns when nobody gives one (any
/// more).
fn hold(card: &str) {
    let Some(own) = own_number(card) else { return };
    let mut held: Option<Lease> = None;
    loop {
        let Ok(Some(lease)) = asked(card, own, held.as_ref()) else {
            return;
        };
        if held
            .as_ref()
            .is_none_or(|before| before.address != lease.address)
        {
            if let Err(error) = give(card, &lease) {
                say(&format!(
                    "The address {} was not taken: {error}",
                    lease.address
                ));
                return;
            }
            say(&format!("This computer has the address {}.", lease.address));
        }
        let names: String = lease
            .names
            .iter()
            .map(|name| format!("nameserver {name}\n"))
            .collect();
        // The same file, not a new one: Home may read only this one.
        let _ = fs::write(NAMES, names);
        let half = Duration::from_secs(u64::from(lease.seconds.clamp(60, 86400) / 2));
        held = Some(lease);
        thread::park_timeout(half);
    }
}

fn own_number(card: &str) -> Option<[u8; 6]> {
    let text = fs::read_to_string(Path::new("/sys/class/net").join(card).join("address")).ok()?;
    let mut bytes = text
        .trim()
        .split(':')
        .map(|two| u8::from_str_radix(two, 16));
    let mut own = [0; 6];
    for byte in &mut own {
        *byte = bytes.next()?.ok()?;
    }
    Some(own)
}

fn asked(card: &str, own: [u8; 6], held: Option<&Lease>) -> io::Result<Option<Lease>> {
    let line = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 68))?;
    line.set_broadcast(true)?;
    // SAFETY: the name and its length go together and live through the call.
    let only = unsafe {
        libc::setsockopt(
            line.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            card.as_ptr().cast(),
            card.len() as libc::socklen_t,
        )
    };
    if only != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut random = [0; 4];
    io::Read::read_exact(&mut fs::File::open("/dev/urandom")?, &mut random)?;
    let number = u32::from_ne_bytes(random);
    let mut taken = held.cloned();
    for wait in [1, 2, 4, 8] {
        let question = match &taken {
            None => lease::ask(own, number),
            Some(lease) => lease::take(own, number, lease),
        };
        line.send_to(&question, (Ipv4Addr::BROADCAST, 67))?;
        let end = Instant::now() + Duration::from_secs(wait);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if !sys::ready(&[line.as_raw_fd()], Some(left)).is_ok_and(|came| came[0]) {
                continue;
            }
            let mut bytes = [0; 1500];
            let length = line.recv(&mut bytes)?;
            match lease::read(&bytes[..length], own, number) {
                Some(Answer::Yes(lease)) => return Ok(Some(lease)),
                Some(Answer::Offer(lease)) if taken.is_none() => {
                    line.send_to(&lease::take(own, number, &lease), (Ipv4Addr::BROADCAST, 67))?;
                    taken = Some(lease);
                }
                Some(Answer::No) => return Ok(None),
                _ => {}
            }
        }
    }
    Ok(None)
}

fn place(address: Ipv4Addr) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..2].copy_from_slice(&(libc::AF_INET as u16).to_ne_bytes());
    bytes[4..8].copy_from_slice(&address.octets());
    bytes
}

fn change<T>(what: u32, value: &T) -> io::Result<()> {
    let any = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .or_else(|_| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)))?;
    // SAFETY: `value` is the structure that Linux reads for this question, and
    // it lives through the call.
    let done = unsafe { libc::ioctl(any.as_raw_fd(), what as libc::Ioctl, value as *const T) };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn card(name: &str, value: &[u8]) -> io::Result<Card> {
    let mut card = Card {
        name: [0; 16],
        value: [0; 24],
    };
    if name.len() >= card.name.len() {
        return Err(io::Error::other("a long name"));
    }
    card.name[..name.len()].copy_from_slice(name.as_bytes());
    card.value[..value.len()].copy_from_slice(value);
    Ok(card)
}

fn up(name: &str) -> io::Result<()> {
    change(SET_FLAGS, &card(name, &UP.to_ne_bytes())?)
}

fn give(name: &str, lease: &Lease) -> io::Result<()> {
    change(SET_ADDRESS, &card(name, &place(lease.address))?)?;
    change(SET_MASK, &card(name, &place(lease.mask))?)?;
    let Some(router) = lease.router else {
        return Ok(());
    };
    let device = std::ffi::CString::new(name)?;
    let route = Route {
        _pad: 0,
        to: place(Ipv4Addr::UNSPECIFIED),
        by: place(router),
        mask: place(Ipv4Addr::UNSPECIFIED),
        flags: libc::RTF_UP | libc::RTF_GATEWAY,
        _more: [0; 3],
        _long: [0; 2],
        metric: 0,
        device: device.as_ptr(),
        _last: [0; 3],
    };
    match change(ADD_ROUTE, &route) {
        Err(error) if error.raw_os_error() == Some(FILE_EXISTS) => Ok(()),
        done => done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shapes that Linux reads, on every machine with 64 bits.
    #[test]
    fn the_shapes_are_those_of_linux() {
        assert_eq!(std::mem::size_of::<Card>(), 40);
        assert_eq!(std::mem::size_of::<Route>(), 120);
        assert_eq!(std::mem::offset_of!(Route, flags), 56);
        assert_eq!(std::mem::offset_of!(Route, metric), 80);
        assert_eq!(std::mem::offset_of!(Route, device), 88);
    }
}
