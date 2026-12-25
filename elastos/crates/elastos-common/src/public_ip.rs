//! Which addresses are public. One rule for every program that may reach
//! public addresses only. Browser's helpers build this same file.

/// Global unicast, excluding the IANA special-use ranges.
pub fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            // IPv4-mapped (::ffff:0:0/96) and NAT64 (64:ff9b::/96) carry an
            // IPv4 address. IPv4-compatible (::/96) is deprecated: never public.
            let embedded = std::net::Ipv4Addr::from((u32::from(s[6]) << 16) | u32::from(s[7]));
            if s[..5] == [0; 5] && s[5] == 0xffff {
                return is_public_ipv4(embedded);
            }
            if s[..6] == [0; 6] {
                return false;
            }
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_public_ipv4(embedded);
            }
            // 6to4 (2002::/16) carries an IPv4 address in bits 16..48.
            if s[0] == 0x2002 {
                return is_public_ipv4(std::net::Ipv4Addr::from(
                    (u32::from(s[1]) << 16) | u32::from(s[2]),
                ));
            }
            let bits = u128::from(v6);
            let within =
                |net: &(u128, u32)| bits & !u128::MAX.checked_shr(net.1).unwrap_or(0) == net.0;
            // Globally reachable blocks inside the IETF 2001::/23 assignment.
            if GLOBAL_IPV6_IN_IETF.iter().any(within) {
                return true;
            }
            (bits >> 125) == 1 && !SPECIAL_USE_IPV6.iter().any(within)
        }
    }
}

/// IANA IPv6 Special-Purpose Address Registry entries inside 2000::/3 that
/// are not globally reachable, as (prefix, length). Everything outside
/// 2000::/3 (::, ::1, 100::/64, fc00::/7, fe80::/10, multicast) is excluded
/// by the 2000::/3 check; mapped, compatible, NAT64 and 6to4 are judged by
/// their IPv4 address above.
const SPECIAL_USE_IPV6: [(u128, u32); 3] = [
    (0x2001_0000 << 96, 23), // IETF assignments: Teredo, benchmarking, ORCHID
    (0x2001_0db8 << 96, 32), // documentation
    (0x3fff_0000 << 96, 20), // documentation
];

/// Globally reachable sub-blocks of 2001::/23 (PCP, TURN and DNS-SD anycast,
/// AMT, AS112-v6).
const GLOBAL_IPV6_IN_IETF: [(u128, u32); 5] = [
    ((0x2001_0001 << 96) | 1, 128),
    ((0x2001_0001 << 96) | 2, 128),
    ((0x2001_0001 << 96) | 3, 128),
    (0x2001_0003 << 96, 32),
    (0x2001_0004_0112 << 80, 48),
];

fn is_public_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    !(a == 0
        || a == 10
        || (a == 100 && (b & 0xc0) == 64)
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (b & 0xf0) == 16)
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b & 0xfe) == 18)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224)
}

#[cfg(test)]
mod tests {
    use super::is_public_ip;

    #[test]
    fn only_global_addresses_are_public() {
        for public in [
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.1",
            "::ffff:93.184.216.34",
            "64:ff9b::5db8:d822",
            "2606:4700:4700::1111",
        ] {
            assert!(is_public_ip(public.parse().unwrap()), "{public}");
        }
        for other in [
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.169.254",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::127.0.0.1",
            "::ffff:100.64.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2001:db8::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public_ip(other.parse().unwrap()), "{other}");
        }
    }
}
