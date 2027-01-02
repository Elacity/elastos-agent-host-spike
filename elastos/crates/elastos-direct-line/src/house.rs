//! What this module asks its own computer: its addresses, and what the standard
//! library does not have of a socket.
use crate::engine::{Local, Way};
use std::ffi::c_int;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

/// The addresses at which another computer may find this one. `None` when the
/// system did not say, which is not the same as having none.
pub fn look_around() -> Option<Local> {
    let mut first = std::ptr::null_mut();
    // SAFETY: the call fills `first`, which is freed below.
    if unsafe { libc::getifaddrs(&mut first) } != 0 {
        return None;
    }
    let mut found = Local::default();
    let mut next = first;
    // SAFETY: a list that the system made, and that is freed after its last use.
    while let Some(entry) = unsafe { next.as_ref() } {
        next = entry.ifa_next;
        let flags = entry.ifa_flags as c_int;
        if flags & libc::IFF_UP == 0 || flags & libc::IFF_LOOPBACK != 0 {
            continue;
        }
        // SAFETY: the pointers of this entry, which are null or an address.
        let (own, mask) = unsafe { (address(entry.ifa_addr), address(entry.ifa_netmask)) };
        match (own, mask) {
            (Some(IpAddr::V4(own)), mask) if !own.is_link_local() => {
                found.addresses.push(IpAddr::V4(own));
                if let (Some(IpAddr::V4(mask)), true) = (mask, flags & libc::IFF_BROADCAST != 0) {
                    let all = Ipv4Addr::from(u32::from(own) | !u32::from(mask));
                    if all != own {
                        found.everybody.push(all);
                    }
                }
            }
            (Some(IpAddr::V6(own)), _) if !own.is_unicast_link_local() => {
                found.addresses.push(IpAddr::V6(own));
            }
            _ => {}
        }
    }
    // SAFETY: the list of the call above, once.
    unsafe { libc::freeifaddrs(first) };
    // The same computer gives the same list, and the older addresses first.
    found.addresses.sort_unstable();
    found.addresses.dedup();
    found.everybody.sort_unstable();
    found.everybody.dedup();
    Some(found)
}

/// # Safety
/// `at` is null or points to an address of the family that it names.
unsafe fn address(at: *const libc::sockaddr) -> Option<IpAddr> {
    // SAFETY: the caller's promise; the family says which form the bytes have.
    unsafe {
        match c_int::from(at.as_ref()?.sa_family) {
            libc::AF_INET => {
                let v4 = at.cast::<libc::sockaddr_in>().read_unaligned();
                Some(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)).into())
            }
            libc::AF_INET6 => {
                let v6 = at.cast::<libc::sockaddr_in6>().read_unaligned();
                Some(Ipv6Addr::from(v6.sin6_addr.s6_addr).into())
            }
            _ => None,
        }
    }
}

fn set(socket: c_int, level: c_int, option: c_int, value: c_int) -> std::io::Result<()> {
    // SAFETY: an open socket and one number of the size that is named.
    let done = unsafe {
        libc::setsockopt(
            socket,
            level,
            option,
            (&raw const value).cast(),
            size_of::<c_int>() as libc::socklen_t,
        )
    };
    match done {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// A socket for the newer addresses alone, so that the older ones can have
/// the same port in a socket of their own.
pub fn newer_socket(port: u16) -> std::io::Result<UdpSocket> {
    // SAFETY: a new socket, owned at once.
    let socket = unsafe {
        let socket = libc::socket(libc::AF_INET6, libc::SOCK_DGRAM, 0);
        if socket < 0 {
            return Err(std::io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(socket)
    };
    // SAFETY: an open socket. No program that Home starts may get it.
    if unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    set(socket.as_raw_fd(), libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, 1)?;
    // SAFETY: an address of zeros is the one of every newer address.
    let mut at: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
    at.sin6_family = libc::AF_INET6 as libc::sa_family_t;
    at.sin6_port = port.to_be();
    #[cfg(target_os = "macos")]
    {
        at.sin6_len = size_of::<libc::sockaddr_in6>() as u8;
    }
    // SAFETY: an open socket, and an address of the size that is named.
    let bound = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const at).cast(),
            size_of::<libc::sockaddr_in6>() as libc::socklen_t,
        )
    };
    match bound {
        0 => Ok(UdpSocket::from(socket)),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// A packet that is too large for the way is lost and not cut in two. Home
/// finds out by itself which size passes. Without this it works all the same.
pub fn keep_whole(socket: &UdpSocket) {
    let newer = socket.local_addr().is_ok_and(|own| own.is_ipv6());
    #[cfg(target_os = "linux")]
    let (level, option, value) = if newer {
        (
            libc::IPPROTO_IPV6,
            libc::IPV6_MTU_DISCOVER,
            libc::IPV6_PMTUDISC_PROBE,
        )
    } else {
        (
            libc::IPPROTO_IP,
            libc::IP_MTU_DISCOVER,
            libc::IP_PMTUDISC_PROBE,
        )
    };
    #[cfg(not(target_os = "linux"))]
    let (level, option, value) = if newer {
        (libc::IPPROTO_IPV6, libc::IPV6_DONTFRAG, 1)
    } else {
        (libc::IPPROTO_IP, libc::IP_DONTFRAG, 1)
    };
    let _ = set(socket.as_raw_fd(), level, option, value);
}

/// The system says at which address of this computer each packet arrived.
/// Without this it chooses the address of an answer, which works for most.
pub fn tell_where(socket: &UdpSocket) {
    let newer = socket.local_addr().is_ok_and(|own| own.is_ipv6());
    let (level, option) = if newer {
        (libc::IPPROTO_IPV6, libc::IPV6_RECVPKTINFO)
    } else {
        (libc::IPPROTO_IP, libc::IP_PKTINFO)
    };
    let _ = set(socket.as_raw_fd(), level, option, 1);
}

/// Room for what the system says beside a packet, placed as it needs it.
type Beside = [u64; 16];

/// The head of a call for one packet, one place and what stands beside it.
/// The pointers must live as long as the call.
fn one(
    place: *mut libc::c_void,
    place_size: usize,
    packet: &mut libc::iovec,
    beside: *mut Beside,
    beside_size: usize,
) -> libc::msghdr {
    // SAFETY: a head of zeros is an empty one.
    let mut head: libc::msghdr = unsafe { std::mem::zeroed() };
    head.msg_name = place;
    head.msg_namelen = place_size as _;
    head.msg_iov = packet;
    head.msg_iovlen = 1;
    head.msg_control = beside.cast();
    head.msg_controllen = beside_size as _;
    head
}

/// One packet: its length, who sent it, and to which address of this computer.
pub fn receive(socket: &UdpSocket, buffer: &mut [u8]) -> std::io::Result<(usize, Way)> {
    // SAFETY: zeros are an address of no family.
    let mut place: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut beside: Beside = [0; 16];
    let mut packet = libc::iovec {
        iov_base: buffer.as_mut_ptr().cast(),
        iov_len: buffer.len(),
    };
    let place_size = size_of_val(&place);
    let at = &raw mut place;
    let mut head = one(
        at.cast(),
        place_size,
        &mut packet,
        &raw mut beside,
        size_of::<Beside>(),
    );
    // SAFETY: an open socket; every pointer of the head lives through the call.
    let length = unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut head, 0) };
    if length < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the call above filled `place`, whose family says its form.
    let from = unsafe { place_of(&raw const place) };
    let from = from.ok_or(std::io::ErrorKind::InvalidData)?;
    // SAFETY: the head and what stands beside it are as the call left them. A
    // part is read only when its two names say what it is.
    let by = unsafe {
        let mut found = None;
        let mut part = libc::CMSG_FIRSTHDR(&raw const head);
        while let Some(beside) = part.as_ref() {
            let data = libc::CMSG_DATA(part);
            match (beside.cmsg_level, beside.cmsg_type) {
                (libc::IPPROTO_IP, libc::IP_PKTINFO) => {
                    let info = data.cast::<libc::in_pktinfo>().read_unaligned();
                    found = Some(Ipv4Addr::from(u32::from_be(info.ipi_addr.s_addr)).into());
                }
                (libc::IPPROTO_IPV6, libc::IPV6_PKTINFO) => {
                    let info = data.cast::<libc::in6_pktinfo>().read_unaligned();
                    found = Some(Ipv6Addr::from(info.ipi6_addr.s6_addr).into());
                }
                _ => {}
            }
            part = libc::CMSG_NXTHDR(&raw const head, part);
        }
        found
    };
    Ok((length as usize, Way { to: from, by }))
}

/// # Safety
/// `at` is filled with an address of the family that it names.
unsafe fn place_of(at: *const libc::sockaddr_storage) -> Option<SocketAddr> {
    // SAFETY: the caller's promise; the family says which form the bytes have.
    unsafe {
        let ip = address(at.cast())?;
        Some(match ip {
            IpAddr::V4(_) => {
                let v4 = at.cast::<libc::sockaddr_in>().read();
                SocketAddr::new(ip, u16::from_be(v4.sin_port))
            }
            IpAddr::V6(ip) => {
                let v6 = at.cast::<libc::sockaddr_in6>().read();
                let port = u16::from_be(v6.sin6_port);
                SocketAddrV6::new(ip, port, v6.sin6_flowinfo, v6.sin6_scope_id).into()
            }
        })
    }
}

/// Send one packet from the address that the way names. If the system does
/// not have it any more, it chooses one.
pub fn send(socket: &UdpSocket, packet: &[u8], way: Way) -> std::io::Result<usize> {
    send_asked(socket, packet, way).or_else(|_| socket.send_to(packet, way.to))
}

/// The same send, without the fallback. A test of this path fails when the
/// system refuses the asked address, which `send` would hide.
pub(crate) fn send_asked(socket: &UdpSocket, packet: &[u8], way: Way) -> std::io::Result<usize> {
    match (way.to, way.by) {
        (SocketAddr::V4(to), Some(IpAddr::V4(by))) => {
            // SAFETY: zeros are an address and a wish that say nothing.
            let (mut at, mut from): (libc::sockaddr_in, libc::in_pktinfo) =
                unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
            at.sin_family = libc::AF_INET as libc::sa_family_t;
            at.sin_port = to.port().to_be();
            at.sin_addr.s_addr = u32::from(*to.ip()).to_be();
            from.ipi_spec_dst.s_addr = u32::from(by).to_be();
            send_from(
                socket,
                packet,
                at,
                (libc::IPPROTO_IP, libc::IP_PKTINFO),
                from,
            )
        }
        (SocketAddr::V6(to), Some(IpAddr::V6(by))) => {
            // SAFETY: as above.
            let (mut at, mut from): (libc::sockaddr_in6, libc::in6_pktinfo) =
                unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
            at.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            at.sin6_port = to.port().to_be();
            at.sin6_addr.s6_addr = to.ip().octets();
            at.sin6_scope_id = to.scope_id();
            from.ipi6_addr.s6_addr = by.octets();
            send_from(
                socket,
                packet,
                at,
                (libc::IPPROTO_IPV6, libc::IPV6_PKTINFO),
                from,
            )
        }
        _ => socket.send_to(packet, way.to),
    }
}

/// `T` is the form of an address, and `F` what the system calls `kind`.
fn send_from<T, F>(
    socket: &UdpSocket,
    packet: &[u8],
    mut to: T,
    kind: (c_int, c_int),
    from: F,
) -> std::io::Result<usize> {
    let mut beside: Beside = [0; 16];
    let size = size_of::<F>() as libc::c_uint;
    // SAFETY: only the size of a part is asked.
    let (whole, own) = unsafe { (libc::CMSG_SPACE(size), libc::CMSG_LEN(size)) };
    assert!(whole as usize <= size_of::<Beside>());
    let mut packet = libc::iovec {
        iov_base: packet.as_ptr().cast_mut().cast(),
        iov_len: packet.len(),
    };
    let at = (&raw mut to).cast();
    let head = one(
        at,
        size_of::<T>(),
        &mut packet,
        &raw mut beside,
        whole as usize,
    );
    // SAFETY: `beside` has room for one part, as was looked at above, and is
    // placed as a part needs it. Every pointer lives through the call, which
    // does not write to the packet.
    let sent = unsafe {
        let part = libc::CMSG_FIRSTHDR(&raw const head);
        (*part).cmsg_level = kind.0;
        (*part).cmsg_type = kind.1;
        (*part).cmsg_len = own as _;
        libc::CMSG_DATA(part).cast::<F>().write_unaligned(from);
        libc::sendmsg(socket.as_raw_fd(), &raw const head, 0)
    };
    match sent {
        0.. => Ok(sent as usize),
        _ => Err(std::io::Error::last_os_error()),
    }
}
