//! Which addresses in front of this server Podnest believes about visitors.

use std::{collections::HashMap, net::IpAddr};

use bollard::models::EndpointSettings;

/// An address range. Two of different kinds never meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    v4: bool,
    /// The bits of an IPv4 address are the first ones.
    start: u128,
    size: u8,
}

impl Range {
    fn new(ip: IpAddr, size: Option<u8>) -> Self {
        let (v4, bits, most) = match ip {
            IpAddr::V4(ip) => (true, u128::from(ip.to_bits()) << 96, 32),
            IpAddr::V6(ip) => (false, ip.to_bits(), 128),
        };
        let size = size.unwrap_or(most).min(most);
        Self { v4, start: bits & mask(size), size }
    }

    fn parse(text: &str) -> Option<Self> {
        let (ip, size) = text.split_once('/').map_or((text, None), |(ip, size)| (ip, Some(size)));
        Some(Self::new(ip.parse().ok()?, size.map(str::parse).transpose().ok()?))
    }

    fn holds(&self, other: &Self) -> bool {
        self.v4 == other.v4
            && self.size <= other.size
            && other.start & mask(self.size) == self.start
    }

    fn halves(&self) -> [Self; 2] {
        let size = self.size + 1;
        [self.start, self.start | 1 << (128 - size)].map(|start| Self { start, size, ..*self })
    }

    fn text(&self) -> String {
        let ip = if self.v4 {
            IpAddr::from(((self.start >> 96) as u32).to_be_bytes())
        } else {
            IpAddr::from(self.start.to_be_bytes())
        };
        format!("{ip}/{}", self.size)
    }

    /// What is left of it without these.
    fn without(self, taken: &[Self], left: &mut Vec<String>) {
        if taken.iter().any(|one| one.holds(&self)) {
            return;
        }
        if taken.iter().any(|one| self.holds(one)) {
            self.halves().into_iter().for_each(|half| half.without(taken, left));
        } else {
            left.push(self.text());
        }
    }
}

fn mask(size: u8) -> u128 {
    u128::MAX.checked_shl(128 - u32::from(size)).unwrap_or(0)
}

/// The listed addresses without those of Docker's networks that Caddy is in. Another web server is
/// never in one of them.
pub fn outside(listed: &[String], networks: &HashMap<String, EndpointSettings>) -> Vec<String> {
    let taken: Vec<_> = networks.values().flat_map(ranges).collect();
    let mut all = Vec::new();
    for text in listed {
        let Some(range) = Range::parse(text) else { continue };
        if !taken.iter().any(|one| one.holds(&range) || range.holds(one)) {
            all.push(text.clone());
            continue;
        }
        let before = all.len();
        range.without(&taken, &mut all);
        if all.len() == before {
            tracing::warn!(
                "{text} in PODNEST_PROXIES is not used, because it is in a network of Docker on \
                 this server. Name the address of the other machine"
            );
        }
    }
    all
}

/// The network of one connection, and its gateway.
fn ranges(network: &EndpointSettings) -> impl Iterator<Item = Range> {
    let range = |ip: &Option<String>, size: Option<i64>| {
        let size = size.map(|size| u8::try_from(size).unwrap_or(0));
        Some(Range::new(ip.as_ref()?.parse().ok()?, size))
    };
    let v6 = &network.global_ipv6_address;
    [
        range(&network.ip_address, network.ip_prefix_len),
        range(&network.gateway, None),
        range(v6, network.global_ipv6_prefix_len),
        range(&network.ipv6_gateway, None),
    ]
    .into_iter()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dockers_own_networks_are_cut_out_of_a_range() {
        let network = EndpointSettings {
            ip_address: Some("172.18.0.5".into()),
            ip_prefix_len: Some(16),
            gateway: Some("172.18.0.1".into()),
            global_ipv6_address: Some("fd00:1::5".into()),
            global_ipv6_prefix_len: Some(64),
            ipv6_gateway: Some(String::new()),
            ..Default::default()
        };
        // As on a server without IPv6.
        let empty = EndpointSettings {
            ip_address: Some("10.0.3.2".into()),
            ip_prefix_len: Some(24),
            global_ipv6_address: Some(String::new()),
            global_ipv6_prefix_len: Some(0),
            ..Default::default()
        };
        let networks = HashMap::from([("one".into(), network), ("two".into(), empty)]);
        let left = |text: &str| outside(&[text.to_owned()], &networks);
        for same in ["203.0.113.7", "172.19.0.0/16", "10.0.4.0/24", "2001:db8::/32", "fd00:2::1"] {
            assert_eq!(left(same), [same]);
        }
        for gone in ["172.18.0.1", "172.18.4.0/24", "172.18.0.0/16", "10.0.3.9", "fd00:1::1"] {
            assert!(left(gone).is_empty(), "{gone}");
        }
        assert_eq!(
            left("172.16.0.0/12"),
            ["172.16.0.0/15", "172.19.0.0/16", "172.20.0.0/14", "172.24.0.0/13"]
        );
        assert_eq!(left("10.0.0.0/22"), ["10.0.0.0/23", "10.0.2.0/24"]);
        let wide = left("fd00:1::/32");
        assert!(wide.len() == 32 && !wide.contains(&"fd00:1::/64".to_owned()), "{wide:?}");
    }
}
