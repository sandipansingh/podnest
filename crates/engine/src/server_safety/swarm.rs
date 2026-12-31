//! Lets the servers of one Docker Swarm through the firewall of each other.

use std::{collections::BTreeSet, net::IpAddr, time::Duration};

use podnest_core::{Error, Result};

use super::{script, shell::Shell};

const LIMIT: Duration = Duration::from_secs(60);

/// Says which other servers are in the same Swarm as this one. Only from their addresses, the
/// firewall lets in what a Swarm needs: ESP, 2377 and 7946 (TCP), 7946 (UDP), and 4789 (UDP) if it
/// was encrypted. It replaces what was said before, so nobody in the list means that the server is
/// in no Swarm any more.
///
/// It may be called again at any time, with or without a firewall: one that is switched on later
/// knows it too. The addresses must be the ones that Docker uses between the servers.
pub async fn let_swarm_in(shell: &Shell, servers: &[IpAddr]) -> Result<()> {
    shell.run(&script(servers)?, LIMIT).await.map(drop)
}

fn script(servers: &[IpAddr]) -> Result<String> {
    let servers: BTreeSet<IpAddr> = servers.iter().map(IpAddr::to_canonical).collect();
    // Docker writes 0.0.0.0 for a manager that does not know its own address.
    if let Some(wrong) =
        servers.iter().find(|ip| ip.is_unspecified() || ip.is_loopback() || ip.is_multicast())
    {
        return Err(Error::conflict(format!("{wrong} is not the address of another server.")));
    }
    let lines = |v4| {
        let of_kind = servers.iter().filter(|ip| ip.is_ipv4() == v4);
        of_kind.map(ToString::to_string).collect::<Vec<_>>().join("\n")
    };
    Ok(script::swarm(&lines(true), &lines(false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_of_single_servers_are_let_in() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let said = script(&[ip("10.0.0.2"), ip("::ffff:10.0.0.2"), ip("2001:db8::7")]).unwrap();
        assert!(said.starts_with("SWARM4='10.0.0.2'\nSWARM6='2001:db8::7'\n"), "{said}");
        for wrong in ["0.0.0.0", "::", "127.0.0.1", "::ffff:0.0.0.0", "224.0.0.1"] {
            assert!(script(&[ip("10.0.0.2"), ip(wrong)]).is_err(), "{wrong}");
        }
    }
}
