//! A stand-in for a second server: a container with SSH and the docker command.
//!
//! Its Docker is the one of this computer, unless `PODNEST_TEST_SECOND_DOCKER` names the socket of
//! another one.
#![allow(dead_code)]

use std::{net::TcpListener, path::Path, process::Command, sync::OnceLock, time::Duration};

use podnest_core::{Config, Secret, new_id};
use podnest_engine::servers::{Login, Places, SshHost, first_contact};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};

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

/// Another server's Docker, for tests that need more than two. This computer reaches its ports at
/// `address`.
#[derive(Clone)]
pub struct Elsewhere {
    pub socket: String,
    pub address: String,
}

/// From `PODNEST_TEST_MORE_DOCKERS`, such as `/tmp/a.sock=10.98.2.2,/tmp/b.sock=10.98.3.2`.
pub fn more_dockers() -> Vec<Elsewhere> {
    let all = std::env::var("PODNEST_TEST_MORE_DOCKERS").unwrap_or_default();
    let read = |one: &str| {
        let (socket, address) = one.split_once('=')?;
        Some(Elsewhere { socket: socket.into(), address: address.into() })
    };
    all.split(',').filter_map(read).collect()
}

impl Elsewhere {
    pub fn docker(&self, args: &[&str]) -> Result<String, String> {
        let host = format!("unix://{}", self.socket);
        try_run(Command::new("docker").args(["-H", &host]).args(args))
    }
}

/// The Docker of the stand-in machine.
pub fn there(args: &[&str]) -> Result<String, String> {
    try_run(Command::new("docker").arg("-H").arg(format!("unix://{}", second_docker())).args(args))
}

/// Makes a socket that leads to the Docker of the stand-in machine, and changes only what that says
/// about the processor. It says it twice, and the order differs between versions.
fn lie_about_the_processor(socket: &Path) {
    let names = [&b"\"Arch\":\"amd64\""[..], b"\"Arch\":\"arm64\""];
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((mut from, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut to = UnixStream::connect(second_docker()).await?;
                let (mut asks, mut answers) = from.split();
                let (mut says, mut hears) = to.split();
                let back = async {
                    let mut part = vec![0; 64 * 1024];
                    loop {
                        let size = says.read(&mut part).await?;
                        if size == 0 {
                            return answers.shutdown().await;
                        }
                        let part = &mut part[..size];
                        for at in 0..size {
                            let is = |name: &&&[u8]| part[at..].starts_with(name);
                            if let Some(name) = names.iter().position(|name| is(&name)) {
                                part[at..at + names[0].len()].copy_from_slice(names[1 - name]);
                            }
                        }
                        answers.write_all(part).await?;
                    }
                };
                let there = async {
                    tokio::io::copy(&mut asks, &mut hears).await?;
                    hears.shutdown().await
                };
                tokio::try_join!(back, there)
            });
        }
    });
}

pub fn config() -> Config {
    Config::from_env().unwrap()
}

/// A machine with SSH, removed at the end.
pub struct Machine {
    pub name: String,
    /// Where its SSH server listens.
    pub host: String,
    pub port: u16,
}

impl Machine {
    /// `options` are for its SSH server, such as `AllowStreamLocalForwarding=no`.
    pub async fn start(options: &[&str]) -> Self {
        Self::start_with(options, &[]).await
    }

    /// `volumes` are for its container, such as `/here:/there`.
    pub async fn start_with(options: &[&str], volumes: &[String]) -> Self {
        Self::start_at("127.0.0.1", &second_docker(), options, volumes).await
    }

    /// `host` is an address of this computer, and `socket` the Docker of the machine.
    pub async fn start_at(host: &str, socket: &str, options: &[&str], volumes: &[String]) -> Self {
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
        let port = TcpListener::bind((host, 0)).unwrap().local_addr().unwrap().port();
        let name = format!("podnest-test-{}", new_id("machine"));
        let machine = Self { name, host: host.into(), port };
        let (publish, socket) =
            (format!("{host}:{port}:22"), format!("{socket}:/var/run/docker.sock"));
        let mut args = vec!["run", "-d", "--name", &machine.name, "-p", &publish, "-v", &socket];
        // For the firewall of its own network.
        args.push("--cap-add=NET_ADMIN");
        args.extend(volumes.iter().flat_map(|volume| ["-v", volume]));
        args.push(MACHINE);
        args.extend(options.iter().flat_map(|option| ["-o", option]));
        // The first one counts.
        args.extend(["-o", "PermitRootLogin=prohibit-password"]);
        // Tests show it wrong keys on purpose, and it would soon refuse every connection.
        args.extend(["-o", "PerSourcePenalties=no"]);
        // As older versions do without being told.
        args.extend(["-o", "AuthorizedKeysFile=.ssh/authorized_keys .ssh/authorized_keys2"]);
        docker(&args);
        machine.wait().await;
        machine
    }

    /// A machine that is ready to be set up, with its own names and ports, because its Docker may
    /// be shared with other tests.
    pub async fn with_places(folder: &Path) -> (Self, Places) {
        Self::with_places_and(folder, &[]).await
    }

    /// The same, but its Docker says that the machine has another kind of processor.
    pub async fn with_another_processor(folder: &Path) -> (Self, Places) {
        let socket = folder.join("other.sock");
        lie_about_the_processor(&socket);
        Self::make(folder, socket.to_str().unwrap(), &[]).await
    }

    /// The same with more volumes, such as the disk of its Docker.
    pub async fn with_places_and(folder: &Path, more: &[String]) -> (Self, Places) {
        Self::make(folder, &second_docker(), more).await
    }

    async fn make(folder: &Path, socket: &str, more: &[String]) -> (Self, Places) {
        // The folder has the same path there. Its Docker runs on this computer, so a socket that a
        // container makes appears here.
        let shared = format!("{0}:{0}", folder.display());
        let volumes = [&[shared], more].concat();
        let machine = Machine::start_at("127.0.0.1", socket, &[], &volumes).await;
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
            fronts: Default::default(),
        };
        if there(&["image", "inspect", CADDY]).is_err() {
            there(&["pull", "-q", CADDY]).unwrap();
        }
        (machine, places)
    }

    pub async fn wait(&self) {
        for _ in 0..100 {
            if first_contact(&self.host, self.port).await.is_ok() {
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
            host: self.host.clone(),
            port: self.port,
            user: user.into(),
            private_key: Secret::from(docker(&["exec", &self.name, "cat", "/client"]) + "\n"),
            host_key: first_contact(&self.host, self.port).await.unwrap(),
            via: None,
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
