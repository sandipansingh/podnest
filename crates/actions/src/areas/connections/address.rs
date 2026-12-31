//! Which addresses a connection may have.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use podnest_core::{Error, Result};
use url::{Host, Url};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Public,
    /// Inside someone's own network.
    Private,
    /// This machine itself, or something that only it can reach, such as the keys of its cloud.
    Here,
}

/// Checks a value that is not secret. One that is no address is fine.
///
/// A name can point anywhere, also later. That is checked when Podnest connects.
pub fn check(field: &str, value: &str, private_allowed: bool) -> Result<()> {
    let Ok(url) = Url::parse(value.trim()) else { return Ok(()) };
    let Some(host) = url.host() else { return Ok(()) };
    let refuse = |message: &str| Err(Error::invalid(field, message));
    if !url.username().is_empty() || url.password().is_some() {
        return refuse(
            "Leave the user name and password out of the address, because the whole team can \
             read it. Use the fields for them.",
        );
    }
    if url.query().is_some() || url.fragment().is_some() {
        return refuse("Leave out everything from the ? or # on in the address.");
    }
    match place(host) {
        Place::Public => Ok(()),
        Place::Private if private_allowed => Ok(()),
        Place::Private => refuse(
            "This address is inside the network of the server. Only the team that manages \
             Podnest may use it.",
        ),
        Place::Here => refuse("This address leads to the server that Podnest runs on."),
    }
}

fn place(host: Host<&str>) -> Place {
    match host {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            let local = name.rsplit('.').next().is_some_and(|end| end == "localhost");
            if local { Place::Here } else { Place::Public }
        }
        Host::Ipv4(ip) => of_v4(ip),
        Host::Ipv6(ip) => of_v6(ip),
    }
}

fn of_v4(ip: Ipv4Addr) -> Place {
    let [a, b, ..] = ip.octets();
    let here = a == 0 || ip.is_loopback() || ip.is_link_local();
    if here || ip.is_multicast() || ip.is_broadcast() {
        Place::Here
    } else if ip.is_private() || (a == 100 && (64..128).contains(&b)) {
        Place::Private
    } else {
        Place::Public
    }
}

fn of_v6(ip: Ipv6Addr) -> Place {
    // An IPv4 address can be written inside an IPv6 one. `::` and `::1` count as such here too.
    let parts = ip.segments();
    if let [0, 0, 0, 0, 0, 0 | 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] = parts {
        return of_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)));
    }
    if IpAddr::V6(ip).is_multicast() || ip.is_unicast_link_local() {
        Place::Here
    } else if ip.is_unique_local() {
        Place::Private
    } else {
        Place::Public
    }
}
