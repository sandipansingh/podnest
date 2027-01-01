//! Puts the scripts together with their settings.

use podnest_actions::areas::server_safety::{KEEP_WITHIN_MINUTES, Step};

use crate::servers::quote;

const COMMON: &str = include_str!("common.sh");
const REPORT: &str = include_str!("report.sh");
const CHANGE: &str = include_str!("change.sh");
const UNDO: &str = include_str!("undo.sh");
const START: &str = include_str!("start.sh");
const SWARM: &str = include_str!("swarm.sh");

/// Fail2ban blocks an address after this many tries in 10 minutes, for this many minutes.
const TRIES: &str = "5";
const BAN_MINUTES: &str = "60";

/// What the scripts must know about the way Podnest gets to the server.
#[derive(Clone, Debug, Default)]
pub struct Way {
    /// It is the server Podnest runs on, so there is no way over SSH.
    pub here: bool,
    /// The port and the fingerprint of the key that Podnest signs in with.
    pub port: Option<u16>,
    pub key: Option<String>,
}

fn settings(values: &[(&str, &str)]) -> String {
    values.iter().map(|(name, value)| format!("{name}={}\n", quote(value))).collect()
}

fn yes(is: bool) -> &'static str {
    if is { "yes" } else { "no" }
}

pub fn report(way: &Way) -> String {
    settings(&[("OWN_KEY", way.key.as_deref().unwrap_or_default())]) + COMMON + REPORT
}

/// Only asks the server which new versions there are.
pub fn refresh(id: &str, way: &Way) -> String {
    start(id, way, "refresh_updates", &[])
}

/// `keep_within` is in seconds. Only tests wait less than `KEEP_WITHIN_MINUTES`.
pub fn change(id: &str, way: &Way, step: &Step, keep_within: Option<u32>) -> String {
    let within = keep_within.unwrap_or(KEEP_WITHIN_MINUTES * 60).to_string();
    let within = ("KEEP_WITHIN", within.as_str());
    let run = |name, more: &[(&str, &str)]| start(id, way, name, more);
    match step {
        Step::Firewall { on: true, ports } => {
            let lines = ports.iter().map(|one| format!("{} {}\n", one.protocol.name(), one.port));
            run("firewall_on", &[within, ("NAMED", &lines.collect::<String>())])
        }
        Step::Firewall { on: false, .. } => run("firewall_off", &[]),
        Step::Passwords { on: true } => run("passwords_on", &[]),
        Step::Passwords { on: false } => run("passwords_off", &[within]),
        Step::Guard { on: true } => {
            run("guard_on", &[("TRIES", TRIES), ("BAN_MINUTES", BAN_MINUTES)])
        }
        Step::Guard { on: false } => run("guard_off", &[]),
        Step::CrowdSec { on: true } => run("crowdsec_on", &[]),
        Step::CrowdSec { on: false } => run("crowdsec_off", &[]),
        Step::Unblock { address } => run("unban", &[("ADDRESS", &address.to_string())]),
        Step::AutomaticUpdates { on: true } => run("automatic_updates 1", &[]),
        Step::AutomaticUpdates { on: false } => run("automatic_updates 0", &[]),
        Step::InstallUpdates { docker } => run("install_updates", &[("DOCKER_TOO", yes(*docker))]),
        Step::Keep => run("keep", &[]),
        Step::TakeBack => run("take_back", &[]),
    }
}

/// The addresses go one per line, IPv4 and IPv6 apart, because each needs a rule of its own.
pub fn swarm(v4: &str, v6: &str) -> String {
    settings(&[("SWARM4", v4), ("SWARM6", v6)]) + COMMON + SWARM
}

fn start(id: &str, way: &Way, run: &str, more: &[(&str, &str)]) -> String {
    let port = way.port.map(|port| port.to_string()).unwrap_or_default();
    let mut script = settings(&[
        ("DO", run),
        ("HERE", yes(way.here)),
        ("SSH_PORT", &port),
        ("OWN_KEY", way.key.as_deref().unwrap_or_default()),
        ("UNDO_SCRIPT", UNDO),
    ]);
    script += &settings(more);
    script += COMMON;
    script += CHANGE;
    settings(&[("ID", id), ("CHANGE", &script)]) + COMMON + START
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rules for containers belong to podnest-firewall and to Docker. Both must stay, also when
    /// a change here takes itself back.
    #[test]
    fn no_script_touches_the_rules_of_others() {
        for script in [COMMON, REPORT, CHANGE, UNDO, START, SWARM] {
            for line in script.lines().filter(|line| !line.trim_start().starts_with('#')) {
                for word in ["flush", "iptables", "PODNEST-", "podnest-firewall"] {
                    assert!(!line.contains(word), "{line}");
                }
                if line.contains("nft delete") {
                    let own = line.contains("$TABLE") || line.contains("inet podnest_safety");
                    assert!(own, "{line}");
                }
            }
        }
    }

    #[test]
    fn what_a_person_typed_has_no_meaning_for_the_shell() {
        let way = Way { key: Some("'; reboot; '".into()), ..Default::default() };
        assert!(report(&way).starts_with(r"OWN_KEY=''\''; reboot; '\'''"));
    }
}
