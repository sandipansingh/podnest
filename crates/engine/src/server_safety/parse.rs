//! Reads what report.sh prints.

use std::{collections::BTreeSet, net::IpAddr};

use podnest_actions::areas::server_safety::{
    Firewall, NamedPort, OpenPort, Pending, PendingKind, Protocol, Report, Update, WorkingKey,
};

/// `None` if the report was cut off.
pub fn parse(text: &str, at: i64) -> Option<Report> {
    let mut report = Report { at, ..Default::default() };
    let mut open = BTreeSet::new();
    let mut whole = false;
    report.updates.known = true;
    for line in text.lines() {
        let words: Vec<&str> = line.split('\t').collect();
        match *words.as_slice() {
            ["system", name] => report.system = name.to_owned(),
            ["systemd"] => report.can_change = true,
            ["apt"] => report.can_update = true,
            ["ssh_port", port] => report.ssh.ports.extend(port.parse::<u16>().ok()),
            ["passwords", allowed] => report.ssh.passwords = Some(allowed == "yes"),
            ["root_login", how] => report.ssh.root_login = Some(how.to_owned()),
            ["ssh_managed"] => report.ssh.managed = true,
            ["working_key", user, key] => report
                .ssh
                .working_keys
                .push(WorkingKey { user: user.to_owned(), fingerprint: key.to_owned() }),
            ["listen", protocol, address, port, program] => {
                // Docker's own list says more about these.
                if program != "docker-proxy" && !only_here(address) {
                    open.extend(open_port(protocol, port, program, false));
                }
            }
            ["docker", name, ports] => {
                open.extend(docker_ports(ports).flat_map(|(protocol, port)| {
                    open_port(protocol, &port.to_string(), name, true)
                }));
            }
            ["other_firewall", name] => report.firewall.other = Some(name.to_owned()),
            ["firewall", "on"] => report.firewall.on = true,
            ["allowed", protocol, port] => {
                let named = protocol_of(protocol).zip(port.parse().ok());
                let named = named.map(|(protocol, port)| NamedPort { protocol, port });
                report.firewall.ports.extend(named);
            }
            ["guard", "on"] => report.guard.on = true,
            ["banned", address] => report.guard.blocked.extend(address.parse::<IpAddr>().ok()),
            ["crowdsec", "on"] => report.crowdsec.on = true,
            ["crowdsec", "other"] => report.crowdsec.other = true,
            ["crowdsec_banned", address] => {
                report.crowdsec.blocked.extend(address.parse::<IpAddr>().ok());
            }
            ["updates_checked", at] => {
                let at = at.parse::<i64>().ok().filter(|at| *at > 0);
                report.updates.checked_at = at.map(|seconds| seconds * 1000);
            }
            ["updates_unknown"] => report.updates.known = false,
            ["update", name, from, to, security, docker] => report.updates.waiting.push(Update {
                name: name.to_owned(),
                from: from.to_owned(),
                to: to.to_owned(),
                security: security == "security",
                docker: docker == "docker",
            }),
            ["automatic_updates"] => report.updates.automatic = true,
            ["restart_needed"] => report.updates.restart_needed = true,
            ["pending", values] => report.pending = pending(values),
            ["end"] => whole = true,
            _ => {}
        }
    }
    report.updates.known &= report.can_update;
    let closed =
        |one: &OpenPort| !one.docker && is_closed(&report.firewall, &report.ssh.ports, one);
    report.open = open.into_iter().map(|one| OpenPort { closed: closed(&one), ..one }).collect();
    whole.then_some(report)
}

fn protocol_of(name: &str) -> Option<Protocol> {
    match name {
        "tcp" => Some(Protocol::Tcp),
        "udp" => Some(Protocol::Udp),
        _ => None,
    }
}

fn open_port(protocol: &str, port: &str, by: &str, docker: bool) -> Option<OpenPort> {
    let (protocol, port) = (protocol_of(protocol)?, port.parse().ok()?);
    Some(OpenPort { port, protocol, by: by.to_owned(), docker, closed: false })
}

/// Addresses such as `127.0.0.53%lo` and `[::1]` answer only the server itself.
fn only_here(address: &str) -> bool {
    let address = address.trim_start_matches('[');
    address.starts_with("127.") || address.starts_with("::1") || address.starts_with("::ffff:127.")
}

/// From `0.0.0.0:80->80/tcp, [::]:3000-3001->3000-3001/tcp, 8080/tcp`. The last one is not open.
fn docker_ports(text: &str) -> impl Iterator<Item = (&str, u16)> {
    text.split(", ")
        .filter_map(|one| {
            let (outside, inside) = one.split_once("->")?;
            let (address, ports) = outside.rsplit_once(':')?;
            let (first, last) = ports.split_once('-').unwrap_or((ports, ports));
            let range = first.parse::<u16>().ok()?..=last.parse::<u16>().ok()?;
            let (_, protocol) = inside.rsplit_once('/')?;
            (!only_here(address)).then_some(range.map(move |port| (protocol, port)))
        })
        .flatten()
}

/// The same rules as `firewall_rules` in change.sh.
fn is_closed(firewall: &Firewall, ssh: &[u16], open: &OpenPort) -> bool {
    let always = match open.protocol {
        Protocol::Tcp => ssh.contains(&open.port) || [80, 443].contains(&open.port),
        Protocol::Udp => [68, 443, 546].contains(&open.port),
    };
    let named = |one: &NamedPort| (one.protocol, one.port) == (open.protocol, open.port);
    firewall.on && !always && !firewall.ports.iter().any(named)
}

fn pending(values: &str) -> Option<Pending> {
    let mut values = values.split(' ');
    let kind = match values.next()? {
        "firewall" => PendingKind::Firewall,
        "passwords" => PendingKind::Passwords,
        _ => return None,
    };
    let mut time = || Some(values.next()?.parse::<i64>().ok()? * 1000);
    Some(Pending { kind, since: time()?, until: time()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = "system\tUbuntu 24.04.3 LTS\nsystemd\napt\nssh_port\t22\npasswords\tno\n\
        root_login\twithout-password\nworking_key\troot\tSHA256:abc\n\
        listen\ttcp\t0.0.0.0\t22\tsshd\nlisten\ttcp\t[::]\t22\tsshd\n\
        listen\tudp\t127.0.0.53%lo\t53\tsystemd-resolve\nlisten\ttcp\t[::1]\t6010\tsshd\n\
        listen\ttcp\t0.0.0.0\t80\tdocker-proxy\nlisten\ttcp\t*\t9100\tnode_exporter\n\
        listen\ttcp\t0.0.0.0\t3306\tmysqld\n\
        docker\tcaddy\t0.0.0.0:80->80/tcp, [::]:80->80/tcp, 443/tcp\n\
        docker\tdb\t127.0.0.1:5432->5432/tcp, 0.0.0.0:7000-7001->7000-7001/udp\n\
        firewall\ton\nallowed\ttcp\t9100\nbanned\t198.51.100.7\n\
        crowdsec\ton\ncrowdsec_banned\t2001:db8::7\nupdates_checked\t1798678691\n\
        update\tlibc6\t2.39-1\t2.39-2\tsecurity\t-\nupdate\tdocker-ce\t1\t2\t-\tdocker\n\
        pending\tfirewall 1798678653 1798679253\n";

    #[test]
    fn a_report_is_read() {
        let report = parse(&format!("{REPORT}end\n"), 5).unwrap();
        assert_eq!((report.at, report.system.as_str()), (5, "Ubuntu 24.04.3 LTS"));
        assert!(report.can_change && report.can_update && report.updates.known);
        assert_eq!((report.ssh.passwords, &report.ssh.ports), (Some(false), &vec![22]));
        assert_eq!(report.ssh.working_keys[0].fingerprint, "SHA256:abc");
        let open: Vec<_> =
            report.open.iter().map(|o| (o.port, o.by.as_str(), o.docker, o.closed)).collect();
        let expected = [
            (22, "sshd", false, false),
            (80, "caddy", true, false),
            (3306, "mysqld", false, true),
            (7000, "db", true, false),
            (7001, "db", true, false),
            (9100, "node_exporter", false, false),
        ];
        assert_eq!(open, expected);
        assert_eq!(report.guard.blocked, ["198.51.100.7".parse::<IpAddr>().unwrap()]);
        assert!(report.crowdsec.on && !report.crowdsec.other);
        assert_eq!(report.crowdsec.blocked, ["2001:db8::7".parse::<IpAddr>().unwrap()]);
        assert_eq!(report.updates.checked_at, Some(1_798_678_691_000));
        let waiting = &report.updates.waiting;
        assert!(waiting[0].security && !waiting[0].docker && waiting[1].docker);
        assert_eq!(report.pending.unwrap().until, 1_798_679_253_000);
    }

    #[test]
    fn half_a_report_does_not_count() {
        assert_eq!(parse(REPORT, 0), None);
    }
}
