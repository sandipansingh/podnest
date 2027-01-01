//! Makes a server ready for apps.

use std::{collections::BTreeMap, time::Duration};

use podnest_core::{Error, Result};
use serde_json::json;

use super::{
    gate,
    link::{Link, quote},
};

/// The same version as in install/server/versions.env. For when Podnest's own Caddy is not there.
pub(crate) const IMAGE: &str = "caddy:2.11.9-alpine";
const SCRIPT: &str = include_str!("set_up.sh");
/// The same files that the installer puts on Podnest's own server.
const FIREWALL: [(&str, &str); 4] = [
    ("FIREWALL", include_str!("../../../../install/server/podnest-firewall")),
    ("FIREWALL_SERVICE", include_str!("../../../../install/server/podnest-firewall.service")),
    ("FIREWALL_PATH", include_str!("../../../../install/server/podnest-firewall.path")),
    ("FIREWALL_TIMER", include_str!("../../../../install/server/podnest-firewall.timer")),
];
/// Installing Docker on a slow server takes minutes.
const LIMIT: Duration = Duration::from_secs(15 * 60);

/// Where Podnest's own parts are on the other server. Only tests need others.
#[derive(Clone, Debug)]
pub struct Places {
    /// The name of Caddy's container.
    pub caddy: String,
    pub network: String,
    /// Holds the socket of Caddy's admin API.
    pub run: String,
    pub data: String,
    /// Holds the socket that leads back to `web`, see `gate.rs`.
    pub gate: String,
    /// Where `web` answers, as seen from here. In a network that only Podnest's own parts are in.
    pub web: String,
    /// How Docker opens Caddy's ports.
    pub ports: String,
    /// The ports that must be free before.
    pub check_ports: String,
    /// Where Caddy answers, by the address of the server, if that is not its port 443.
    pub fronts: BTreeMap<String, String>,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            caddy: "podnest-caddy".into(),
            network: "podnest".into(),
            run: "/run/caddy".into(),
            data: "/var/lib/podnest/caddy".into(),
            gate: "/run/podnest-gate".into(),
            web: "podnest-web.podnest-system_database:3000".into(),
            ports: "-p 80:80 -p 443:443 -p 443:443/udp".into(),
            check_ports: "80 443".into(),
            fronts: BTreeMap::new(),
        }
    }
}

impl Places {
    /// Those of one server. A test with several puts `{host}` into the folders, because all are on
    /// the same computer.
    pub(super) fn on(self, host: &str) -> Self {
        let own = |text: &str| text.replace("{host}", host);
        Self { run: own(&self.run), data: own(&self.data), gate: own(&self.gate), ..self }
    }

    pub(super) fn front(&self, host: &str) -> String {
        match self.fronts.get(host) {
            Some(front) => front.clone(),
            None if host.contains(':') => format!("[{host}]:443"),
            None => format!("{host}:443"),
        }
    }

    pub fn caddy_socket(&self) -> String {
        format!("{}/admin.sock", self.run)
    }
}

/// A Caddy that was made from another image than `image` is replaced. Without one, it stays.
pub async fn set_up(link: &Link, places: &Places, image: Option<&str>) -> Result<()> {
    let start = start_config().to_string();
    let settings = [
        ("IMAGE", image.unwrap_or(IMAGE)),
        ("REPLACE", if image.is_some() { "yes" } else { "" }),
        ("START", &start),
        ("CADDY", &places.caddy),
        ("NETWORK", &places.network),
        ("RUN", &places.run),
        ("DATA", &places.data),
        ("GATE", &places.gate),
        ("GATE_INSIDE", gate::INSIDE),
        ("PORTS", &places.ports),
        ("CHECK_PORTS", &places.check_ports),
    ];
    let mut script: String = settings
        .iter()
        .chain(&FIREWALL)
        .map(|(name, value)| format!("{name}={}\n", quote(value)))
        .collect();
    script.push_str(SCRIPT);

    let output = link.run("exec sh -s", script.as_bytes(), LIMIT).await?;
    let said = String::from_utf8_lossy(&output.err);
    match output.exit_code {
        0 => Ok(()),
        64 => Err(Error::conflict(said.trim().lines().last().unwrap_or_default())),
        code => {
            tracing::error!("setting up {} ended with {code}: {said}", link.login().host);
            let last = said.trim().lines().last().unwrap_or("no reason was given");
            // It comes from programs such as apt, and only the person can solve it there.
            let last: String = last.chars().filter(|c| !c.is_control()).take(300).collect();
            Err(Error::conflict(format!("The server could not be set up: {last}")))
        }
    }
}

/// Until the first routes arrive. Later starts use the routes that Caddy saved.
fn start_config() -> serde_json::Value {
    let page = json!({
        "handler": "static_response",
        "status_code": 503,
        "headers": { "Retry-After": ["5"] },
        "body": "Podnest is starting.",
    });
    let server = json!({
        "listen": [":80"],
        "automatic_https": { "disable": true },
        "routes": [{ "handle": [page] }],
    });
    json!({
        "admin": { "listen": "unix//run/caddy/admin.sock" },
        "apps": { "http": { "grace_period": "30s", "servers": { "start": server } } },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cloud must not rent out a server that one of these scripts then refuses.
    #[test]
    fn the_scripts_and_the_clouds_know_the_same_systems() {
        let known = podnest_integrations::clouds::SYSTEMS.map(|s| format!("\"{s}\"")).join(" | ");
        for script in [SCRIPT, include_str!("../../../../install/install.sh")] {
            assert!(script.contains(&format!("    {known}) ;;\n")), "{known}");
        }
    }

    #[test]
    fn caddy_has_the_version_of_the_installer() {
        let file = include_str!("../../../../install/server/versions.env");
        assert!(file.lines().any(|line| line == format!("CADDY_IMAGE={IMAGE}")));
    }

    #[test]
    fn web_has_the_name_that_the_installer_gives_it() {
        let file = include_str!("../../../../install/server/compose.yml");
        let project = file.lines().find_map(|line| line.strip_prefix("name: ")).unwrap();
        let project = project.split(' ').next().unwrap();
        assert!(file.contains("container_name: podnest-web\n"));
        assert!(file.contains("\n  database:\n    internal: true\n"));
        assert_eq!(Places::default().web, format!("podnest-web.{project}_database:3000"));
    }

    /// Otherwise Ubuntu restarts every program whose library was replaced, such as a database.
    #[test]
    fn docker_is_installed_without_restarting_other_programs() {
        for script in [SCRIPT, include_str!("../../../../install/install.sh")] {
            assert!(script.contains(" NEEDRESTART_SUSPEND=1"));
            assert!(!script.contains("NEEDRESTART_MODE"));
        }
    }

    /// The page tells people how to take away what this puts on a server.
    #[test]
    fn the_docs_know_the_names_of_what_stays_on_a_removed_server() {
        let page = include_str!("../../../../site/src/content/docs/servers/remove-a-server.md");
        let Places { caddy, network, run, data, gate, .. } = Places::default();
        for line in [
            format!("docker rm -f {caddy}\n"),
            format!("docker network rm {network}\n"),
            format!(" {data} {gate} {run}\n"),
        ] {
            assert!(page.contains(&line), "{line}");
        }
    }
}
