//! What kind of address this is.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// From <https://www.cloudflare.com/ips/>, read on 31 December 2026.
const CLOUDFLARE_4: [(Ipv4Addr, u32); 15] = [
    (Ipv4Addr::new(173, 245, 48, 0), 20),
    (Ipv4Addr::new(103, 21, 244, 0), 22),
    (Ipv4Addr::new(103, 22, 200, 0), 22),
    (Ipv4Addr::new(103, 31, 4, 0), 22),
    (Ipv4Addr::new(141, 101, 64, 0), 18),
    (Ipv4Addr::new(108, 162, 192, 0), 18),
    (Ipv4Addr::new(190, 93, 240, 0), 20),
    (Ipv4Addr::new(188, 114, 96, 0), 20),
    (Ipv4Addr::new(197, 234, 240, 0), 22),
    (Ipv4Addr::new(198, 41, 128, 0), 17),
    (Ipv4Addr::new(162, 158, 0, 0), 15),
    (Ipv4Addr::new(104, 16, 0, 0), 13),
    (Ipv4Addr::new(104, 24, 0, 0), 14),
    (Ipv4Addr::new(172, 64, 0, 0), 13),
    (Ipv4Addr::new(131, 0, 72, 0), 22),
];
const CLOUDFLARE_6: [(Ipv6Addr, u32); 7] = [
    (Ipv6Addr::new(0x2400, 0xcb00, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2803, 0xf800, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2405, 0xb500, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2405, 0x8100, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2a06, 0x98c0, 0, 0, 0, 0, 0, 0), 29),
    (Ipv6Addr::new(0x2c0f, 0xf248, 0, 0, 0, 0, 0, 0), 32),
];

pub fn is_cloudflare(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => CLOUDFLARE_4
            .iter()
            .any(|(net, bits)| (ip.to_bits() ^ net.to_bits()) >> (32 - bits) == 0),
        IpAddr::V6(ip) => CLOUDFLARE_6
            .iter()
            .any(|(net, bits)| (ip.to_bits() ^ net.to_bits()) >> (128 - bits) == 0),
    }
}

/// Its networks, such as `173.245.48.0/20`.
pub fn cloudflare() -> Vec<String> {
    let four = CLOUDFLARE_4.iter().map(|(net, bits)| format!("{net}/{bits}"));
    four.chain(CLOUDFLARE_6.iter().map(|(net, bits)| format!("{net}/{bits}"))).collect()
}

/// An address on the internet, not one of this server, its network or its cloud.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a >= 224
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19)))
        }
        // Everything on the internet is in 2000::/3. The two others carry an IPv4 address inside.
        IpAddr::V6(ip) => {
            let part = ip.segments();
            part[0] & 0xe000 == 0x2000 && part[0] != 0x2002 && !(part[0] == 0x2001 && part[1] == 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_inside_are_told_from_addresses_on_the_internet() {
        for ip in ["8.8.8.8", "172.15.0.1", "100.128.0.1", "2606:4700::1", "2a00::1"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.17.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
            "2001:0:1::",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn cloudflare_is_known_by_its_addresses() {
        for ip in ["104.16.0.1", "104.27.255.255", "172.71.0.1", "2606:4700:20::1", "2a06:98c7::1"]
        {
            assert!(is_cloudflare(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["104.28.0.1", "172.72.0.1", "203.0.113.7", "2606:4701::1", "2a06:98c8::1"] {
            assert!(!is_cloudflare(ip.parse().unwrap()), "{ip}");
        }
    }
}
