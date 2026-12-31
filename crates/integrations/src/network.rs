//! Which addresses Podnest may connect to for a team.
//!
//! A person types the address, but Podnest connects from inside the server, past its firewall. So
//! the place that a name really points to is checked right before connecting, and only what passed
//! is connected to. DNS has no chance to answer something else in between.

use std::{
    error::Error as StdError,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use podnest_core::Error;
use reqwest::{
    ClientBuilder,
    dns::{Addrs, Name, Resolve, Resolving},
};
use tokio::net::{TcpStream, lookup_host};
use url::{Host, Url};

/// Who may have Podnest connect to an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Nobody: this machine itself, or what only machines beside it use, such as the page where a
    /// cloud hands out the server's own keys.
    Never,
    /// A private network. Only the team that owns the install, because the network is theirs.
    Private,
    /// Everybody.
    Public,
}

/// Where an address is. For a name, look at every address that it points to.
pub fn place(ip: IpAddr) -> Place {
    match ip {
        IpAddr::V4(ip) => place_v4(ip),
        IpAddr::V6(ip) => place_v6(ip),
    }
}

fn place_v4(ip: Ipv4Addr) -> Place {
    match ip.octets() {
        [0 | 127 | 224.., ..] | [169, 254, ..] | [192, 0, 0, _] => Place::Never,
        // Two clouds that answer their servers at an address that looks like any other.
        [100, 100, 100, 200] | [168, 63, 129, 16] => Place::Never,
        [10, ..] | [172, 16..=31, ..] | [192, 168, ..] => Place::Private,
        // Between a provider and its customers, also used by VPNs, and for measuring networks.
        [100, 64..=127, ..] | [198, 18..=19, ..] => Place::Private,
        _ => Place::Public,
    }
}

fn place_v6(ip: Ipv6Addr) -> Place {
    // These stand for an IPv4 address. `::` and `::1` come out as 0.0.0.0 and 0.0.0.1.
    let v4 = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        place_v4(Ipv4Addr::new(a, b, c, d))
    };
    match ip.segments() {
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] => v4(high, low),
        [0, 0, 0, 0, 0xffff, 0, high, low] => v4(high, low),
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => v4(high, low),
        [0x2002, high, low, ..] => v4(high, low),
        [0xfe80..=0xfebf | 0xff00.., ..] => Place::Never,
        // Amazon and Google hand out a server's own keys here.
        [0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254] | [0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254] => {
            Place::Never
        }
        [0xfc00..=0xfdff | 0xfec0..=0xfeff, ..] | [0x64, 0xff9b, 1, ..] => Place::Private,
        _ => Place::Public,
    }
}

/// What the owner of some settings may reach. The default is what any team may.
///
/// For whoever connects without a provider: `Reach::new(first_team).connect(host, port)`.
#[derive(Clone, Copy, Debug)]
pub struct Reach {
    /// It may use private networks, and see what the other side answered.
    pub first_team: bool,
    /// For stand-ins in tests. In the real program nothing can turn it on.
    this_machine: bool,
}

impl Default for Reach {
    fn default() -> Self {
        Self { first_team: cfg!(test), this_machine: cfg!(test) || switched_on() }
    }
}

#[cfg(feature = "testing")]
static THIS_MACHINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets this test program connect to stand-ins on 127.0.0.1. It is only there with the feature
/// `testing`, which belongs in `[dev-dependencies]` and nowhere else.
#[cfg(feature = "testing")]
pub fn allow_this_machine() {
    THIS_MACHINE.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn switched_on() -> bool {
    #[cfg(feature = "testing")]
    return THIS_MACHINE.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(feature = "testing"))]
    false
}

impl Reach {
    /// `first_team` is whether it is for the team that owns the install
    /// (`podnest_actions::instance_team`).
    pub fn new(first_team: bool) -> Self {
        Self { first_team, ..Self::default() }
    }

    /// Makes a client connect only where this allows. An IP address in a URL is not looked up, so
    /// ask `check_url` before each request.
    pub fn guard(self, client: ClientBuilder) -> ClientBuilder {
        // A proxy would look up the name by itself, so nobody could check where it leads.
        client.dns_resolver(self).no_proxy()
    }

    /// Checks a URL whose host is an IP address. A name is checked when the client connects.
    pub fn check_url(self, url: &Url) -> Result<(), Unreachable> {
        match url.host() {
            Some(Host::Ipv4(ip)) => self.check(ip.into()),
            Some(Host::Ipv6(ip)) => self.check(ip.into()),
            _ => Ok(()),
        }
    }

    /// As in the real program, for tests of the check itself.
    #[cfg(test)]
    pub(crate) fn real(first_team: bool) -> Self {
        Self { first_team, this_machine: false }
    }

    pub fn check(self, ip: IpAddr) -> Result<(), Unreachable> {
        match place(ip) {
            Place::Public => Ok(()),
            Place::Private if self.first_team => Ok(()),
            Place::Never if self.allows_this_machine(ip) => Ok(()),
            place => Err(Unreachable::Refused(place)),
        }
    }

    pub(crate) fn allows_this_machine(self, ip: IpAddr) -> bool {
        self.this_machine && ip.to_canonical().is_loopback()
    }

    /// The addresses of a name that may be connected to. Connect to these, never to the name.
    pub async fn addresses(self, host: &str, port: u16) -> Result<Vec<SocketAddr>, Unreachable> {
        let found = lookup_host((host, port)).await.map_err(|_| Unreachable::Failed)?;
        self.allowed(found)
    }

    fn allowed(
        self,
        found: impl Iterator<Item = SocketAddr>,
    ) -> Result<Vec<SocketAddr>, Unreachable> {
        let (mut allowed, mut problem) = (Vec::new(), Unreachable::Failed);
        for address in found {
            match self.check(address.ip()) {
                Ok(()) => allowed.push(address),
                Err(error) => problem = error,
            }
        }
        if allowed.is_empty() { Err(problem) } else { Ok(allowed) }
    }

    pub async fn connect(self, host: &str, port: u16) -> Result<TcpStream, Unreachable> {
        let addresses = self.addresses(host, port).await?;
        TcpStream::connect(&addresses[..]).await.map_err(|_| Unreachable::Failed)
    }
}

/// `reqwest` asks this for every name, and connects only to what it returns. It does not ask for an
/// IP address in a URL, so `Http` checks those.
impl Resolve for Reach {
    fn resolve(&self, name: Name) -> Resolving {
        let reach = *self;
        Box::pin(async move {
            // `reqwest` puts in the port.
            let addresses = reach.addresses(name.as_str(), 0).await?;
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unreachable {
    /// Podnest did not even try.
    Refused(Place),
    /// There is no such name, or nobody answers there.
    Failed,
}

impl Unreachable {
    /// The one inside another library's error.
    pub fn within(error: &(dyn StdError + 'static)) -> Option<Self> {
        let mut next = Some(error);
        while let Some(error) = next {
            if let Some(found) = error.downcast_ref() {
                return Some(*found);
            }
            next = error.source();
        }
        None
    }

    /// For a person. `None` if it was tried, because then the provider can say more.
    pub fn refusal(self, provider: &str) -> Option<Error> {
        let text = match self {
            Self::Failed => return None,
            Self::Refused(Place::Private) => {
                "is in a private network. Podnest connects to those only for the team that owns \
                 this install."
            }
            Self::Refused(_) => {
                "has an address that leads to this server itself. Podnest never connects there. \
                 Enter one that other computers can use too."
            }
        };
        Some(Error::invalid("connection", format!("{provider} {text}")))
    }
}

impl fmt::Display for Unreachable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Refused(_) => "this address is not allowed",
            Self::Failed => "this address could not be reached",
        })
    }
}

impl StdError for Unreachable {}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_are(expected: Place, addresses: &[&str]) {
        for address in addresses {
            assert_eq!(place(address.parse().unwrap()), expected, "{address}");
        }
    }

    #[test]
    fn this_machine_and_what_is_beside_it_are_for_nobody() {
        all_are(
            Place::Never,
            &[
                "127.0.0.1",
                "127.255.255.254",
                "0.0.0.0",
                "0.1.2.3",
                "169.254.169.254",
                "169.254.0.1",
                "192.0.0.192",
                "168.63.129.16",
                "100.100.100.200",
                "224.0.0.1",
                "240.0.0.1",
                "255.255.255.255",
                "::",
                "::1",
                "fe80::1",
                "febf::1",
                "ff02::1",
                "fd00:ec2::254",
                "fd20:ce::254",
                // IPv4 written as IPv6.
                "::ffff:127.0.0.1",
                "::ffff:0.0.0.0",
                "::ffff:169.254.169.254",
                "::ffff:0:127.0.0.1",
                "::127.0.0.1",
                "64:ff9b::169.254.169.254",
                "2002:7f00:1::",
            ],
        );
    }

    #[test]
    fn private_networks_are_told_apart_from_public_ones() {
        all_are(
            Place::Private,
            &[
                "10.0.0.1",
                "10.255.255.255",
                "172.16.0.1",
                "172.31.255.255",
                "192.168.1.1",
                "100.64.0.1",
                "100.127.255.255",
                "198.18.0.1",
                "fc00::1",
                "fd12:3456::1",
                "fec0::1",
                "64:ff9b:1::1",
                "::ffff:10.0.0.1",
                "::ffff:192.168.1.1",
                "64:ff9b::10.0.0.1",
                "2002:a00:1::",
            ],
        );
        all_are(
            Place::Public,
            &[
                "1.1.1.1",
                "9.255.255.255",
                "11.0.0.0",
                "172.15.255.255",
                "172.32.0.0",
                "192.167.255.255",
                "192.169.0.0",
                "169.253.255.255",
                "169.255.0.0",
                "100.63.255.255",
                "100.128.0.0",
                "126.255.255.255",
                "128.0.0.0",
                "223.255.255.255",
                "2606:4700:4700::1111",
                "::ffff:1.1.1.1",
                "64:ff9b::1.1.1.1",
                "2002:101:101::",
            ],
        );
    }

    #[test]
    fn only_the_first_team_reaches_private_networks_and_nobody_this_machine() {
        let check = |first_team, ip: &str| Reach::real(first_team).check(ip.parse().unwrap());
        for first_team in [true, false] {
            for ip in ["127.0.0.1", "::1", "0.0.0.0", "169.254.169.254", "::ffff:127.0.0.1"] {
                let refused = Err(Unreachable::Refused(Place::Never));
                assert_eq!(check(first_team, ip), refused, "{ip}");
            }
            assert_eq!(check(first_team, "1.1.1.1"), Ok(()));
        }
        for ip in ["10.0.0.5", "192.168.1.1", "fd12::1", "::ffff:172.16.0.1"] {
            assert_eq!(check(true, ip), Ok(()), "{ip}");
            assert_eq!(check(false, ip), Err(Unreachable::Refused(Place::Private)), "{ip}");
        }
        // The switch for stand-ins opens this machine and nothing else.
        let test = Reach { first_team: false, this_machine: true };
        assert_eq!(test.check("127.0.0.1".parse().unwrap()), Ok(()));
        for ip in ["169.254.169.254", "10.0.0.1", "0.0.0.0"] {
            assert!(test.check(ip.parse().unwrap()).is_err(), "{ip}");
        }
    }

    #[test]
    fn of_a_mixed_answer_only_the_allowed_addresses_are_used() {
        let found = |all: &[&str]| -> Vec<SocketAddr> {
            all.iter().map(|ip| SocketAddr::new(ip.parse().unwrap(), 443)).collect()
        };
        let mixed = found(&["127.0.0.1", "1.1.1.1", "10.0.0.1", "::1"]);
        let allowed = |first_team| Reach::real(first_team).allowed(mixed.clone().into_iter());
        assert_eq!(allowed(false).unwrap(), found(&["1.1.1.1"]));
        assert_eq!(allowed(true).unwrap(), found(&["1.1.1.1", "10.0.0.1"]));
        let nothing = Reach::real(true).allowed(std::iter::empty());
        assert_eq!(nothing, Err(Unreachable::Failed));
    }

    #[tokio::test]
    async fn a_name_is_judged_by_where_it_points() {
        // The system's own resolver also understands the short and odd ways to write 127.0.0.1.
        for host in ["localhost", "127.0.0.1", "127.1", "0x7f.0.0.1", "2130706433", "::1"] {
            let found = Reach::real(true).addresses(host, 80).await;
            assert_eq!(found, Err(Unreachable::Refused(Place::Never)), "{host}");
        }
        let refused = Err(Unreachable::Refused(Place::Private));
        assert_eq!(Reach::real(false).addresses("10.1", 80).await, refused);
        assert_eq!(Reach::real(true).addresses("10.1", 80).await.unwrap().len(), 1);
    }
}
