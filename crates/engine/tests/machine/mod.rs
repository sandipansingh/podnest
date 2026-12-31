//! A stand-in for a second server: a container with SSH and the docker command.
//!
//! Its Docker is the one of this computer, unless `PODNEST_TEST_SECOND_DOCKER` names the socket of
//! another one.
#![allow(dead_code)]

use std::{net::TcpListener, path::Path, process::Command, sync::OnceLock, time::Duration};

use podnest_core::{Config, Secret, new_id};
use podnest_engine::servers::{Login, Places, SshHost, first_contact};

pub const IMAGE: &str = "busybox:1.37";
pub const CADDY: &str = "caddy:2.11.9-alpine";
pub const MACHINE: &str = "podnest-test-machine";

pub fn second_docker() -> String {
    std::env::var("PODNEST_TEST_SECOND_DOCKER").unwrap_or("/var/run/docker.sock".into())
}

pub fn try_run(command: &mut Command) -> Result<String, String> {
    let out = command.output().expect("the docker command");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

pub fn docker(args: &[&str]) -> String {
    try_run(Command::new("docker").args(args)).unwrap_or_else(|e| panic!("docker {args:?}: {e}"))
}

/// The Docker of the stand-in machine.
pub fn there(args: &[&str]) -> Result<String, String> {
    try_run(Command::new("docker").arg("-H").arg(format!("unix://{}", second_docker())).args(args))
}

pub fn config() -> Config {
    Config::from_env().unwrap()
}

/// A machine with SSH, removed at the end.
pub struct Machine {
    pub name: String,
    pub port: u16,
}

impl Machine {
    /// `options` are for its SSH server, such as `AllowStreamLocalForwarding=no`.
    pub async fn start(options: &[&str]) -> Self {
        Self::start_with(options, &[]).await
    }

    /// `volumes` are for its container, such as `/here:/there`.
    pub async fn start_with(options: &[&str], volumes: &[String]) -> Self {
        static BUILT: OnceLock<()> = OnceLock::new();
        BUILT.get_or_init(|| {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/machine");
            docker(&["build", "-q", "-t", MACHINE, folder.to_str().unwrap()]);
            if docker(&["images", "-q", IMAGE]).is_empty() {
                docker(&["pull", "-q", IMAGE]);
            }
            if there(&["image", "inspect", IMAGE]).is_err() {
                there(&["pull", "-q", IMAGE]).unwrap();
            }
        });
        // Not a port that Docker picks, because that one changes when the machine restarts.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let machine = Self { name: format!("podnest-test-{}", new_id("machine")), port };
        let (publish, socket) =
            (format!("127.0.0.1:{port}:22"), format!("{}:/var/run/docker.sock", second_docker()));
        let mut args = vec!["run", "-d", "--name", &machine.name, "-p", &publish, "-v", &socket];
        // For the firewall of its own network.
        args.push("--cap-add=NET_ADMIN");
        args.extend(volumes.iter().flat_map(|volume| ["-v", volume]));
        args.push(MACHINE);
        args.extend(options.iter().flat_map(|option| ["-o", option]));
        // The first one counts.
        args.extend(["-o", "PermitRootLogin=prohibit-password"]);
        docker(&args);
        machine.wait().await;
        machine
    }

    /// A machine that is ready to be set up, with its own names and ports, because its Docker may
    /// be shared with other tests.
    pub async fn with_places(folder: &Path) -> (Self, Places) {
        // The folder has the same path there. Its Docker runs on this computer, so a socket that a
        // container makes appears here.
        let shared = format!("{0}:{0}", folder.display());
        let machine = Machine::start_with(&[], &[shared]).await;
        // Its Docker may be shared with other tests, so the names and ports are its own.
        let place = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        let places = Places {
            caddy: format!("{}-caddy", machine.name),
            network: format!("{}-network", machine.name),
            run: place("run"),
            data: place("data"),
            gate: place("gate"),
            web: "127.0.0.1:1".into(),
            ports: "-p 127.0.0.1::80".into(),
            check_ports: String::new(),
        };
        if there(&["image", "inspect", CADDY]).is_err() {
            there(&["pull", "-q", CADDY]).unwrap();
        }
        (machine, places)
    }

    pub async fn wait(&self) {
        for _ in 0..100 {
            if first_contact("127.0.0.1", self.port).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("no SSH: {}", docker(&["logs", &self.name]));
    }

    /// Sends a signal to every open SSH connection, but not to the server that takes new ones.
    pub fn signal_connections(&self, signal: &str) {
        let script = format!(
            "for one in /proc/[0-9]*; do id=${{one#/proc/}}; [ $id != 1 ] && \
             grep -qs sshd $one/comm && kill -{signal} $id; done; true"
        );
        docker(&["exec", &self.name, "sh", "-c", &script]);
    }

    pub async fn login(&self, user: &str) -> Login {
        Login {
            host: "127.0.0.1".into(),
            port: self.port,
            user: user.into(),
            private_key: Secret::from(docker(&["exec", &self.name, "cat", "/client"]) + "\n"),
            host_key: first_contact("127.0.0.1", self.port).await.unwrap(),
        }
    }

    pub async fn host(&self, user: &str) -> SshHost {
        SshHost::new(self.login(user).await, &config()).unwrap()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-fv", &self.name]).output().ok();
    }
}
