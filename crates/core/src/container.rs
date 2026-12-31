use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Secret;

/// Everything needed to start one container.
#[derive(Clone, Debug, Default)]
pub struct ContainerSpec {
    pub name: String,
    pub image: String,
    pub env: BTreeMap<String, Secret>,
    /// Empty means the image's own. Give `command` too, because Docker then ignores the image's.
    pub entrypoint: Option<Vec<String>>,
    /// Empty means the image's own command.
    pub command: Option<Vec<String>>,
    /// Decides the network. Containers of different environments cannot reach each other.
    pub environment_id: String,
    /// Extra names it answers to inside its environment's network.
    pub aliases: Vec<String>,
    pub mounts: Vec<Mount>,
    /// Whether `mounts` may hold folders of the server. Set it only after checking that the person
    /// who chose them has the permission `servers.mount`, which gives control of the server and is
    /// for the Owner alone. Named volumes do not need it.
    pub server_folders: bool,
    /// Ports that can be reached from outside the server. Apps do not need any, because their
    /// visitors come through Caddy.
    pub ports: Vec<Port>,
    pub memory_mb: u64,
    /// Thousandths of a CPU core. Empty means no limit.
    pub cpu_milli: Option<u64>,
    pub labels: BTreeMap<String, String>,
    /// Whether Docker starts it again after a crash or a reboot.
    pub restart: bool,
}

/// A command for inside a container.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContainerCommand {
    /// The program and its arguments. Never put a secret here: everyone on the server can read the
    /// arguments of a running program, and Docker writes them to its events.
    pub args: Vec<String>,
    /// Here is the place for secrets.
    pub env: BTreeMap<String, Secret>,
}

impl ContainerCommand {
    pub fn new<T: Into<String>>(args: impl IntoIterator<Item = T>) -> Self {
        Self { args: args.into_iter().map(Into::into).collect(), env: BTreeMap::new() }
    }

    pub fn env(mut self, name: &str, value: impl Into<Secret>) -> Self {
        self.env.insert(name.to_owned(), value.into());
        self
    }
}

/// A TCP port of a container that is opened on all addresses of the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port {
    pub container: u16,
    pub server: u16,
}

/// A volume or folder that a container can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    /// A volume name, or a folder on the server if it starts with `/`.
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

/// One line of a build log or an app log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LogLine {
    pub at_ms: i64,
    /// Where it comes from, such as a container's name or a build step.
    pub source: String,
    pub stream: Stream,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Out,
    Err,
    /// Written by Podnest itself, not by the app.
    Podnest,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_container_does_not_print_its_values() {
        let spec = ContainerSpec {
            name: "my-shop".into(),
            env: BTreeMap::from([("KEY".into(), Secret::from("hunter2"))]),
            ..Default::default()
        };
        let text = format!("{spec:?}");
        assert!(text.contains("KEY") && !text.contains("hunter2"));
    }

    #[test]
    fn a_log_line_has_one_json_shape() {
        let line = LogLine {
            at_ms: 5,
            source: "build".into(),
            stream: Stream::Podnest,
            text: "Starting".into(),
        };
        let json = serde_json::to_value(&line).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "at_ms": 5, "source": "build", "stream": "podnest", "text": "Starting" })
        );
        assert_eq!(serde_json::from_value::<LogLine>(json).unwrap(), line);
    }
}
