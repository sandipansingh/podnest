//! Which addresses a connection may have.

use podnest_core::{Error, Result};
use podnest_integrations::network::{self, Place};
use url::{Host, Url};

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
        Place::Never => refuse("This address leads to the server that Podnest runs on."),
    }
}

fn place(host: Host<&str>) -> Place {
    match host {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            let local = name.rsplit('.').next().is_some_and(|end| end == "localhost");
            if local { Place::Never } else { Place::Public }
        }
        Host::Ipv4(ip) => network::place(ip.into()),
        Host::Ipv6(ip) => network::place(ip.into()),
    }
}
