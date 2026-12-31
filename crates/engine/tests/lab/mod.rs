//! Several servers in one Docker Swarm, as privileged containers. Everything is removed at the end.
#![allow(dead_code)]

use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use podnest_core::{Secret, new_id};
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use tokio::time::sleep;

use crate::world::World;

const IMAGE: &str = "podnest-test-lab";
/// Already on every server, so that a test does not download them again and again.
const READY: [&str; 2] = ["busybox:1.37", "caddy:2.11.9-alpine"];
const FIREWALL: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../install/server/podnest-firewall");

pub struct Lab {
    id: String,
    net: String,
    pub key: Secret,
    count: usize,
    /// A server that comes back needs its files again.
    images: tempfile::TempDir,
}

/// How many times longer everything may take, for a computer that is only simulated.
pub fn slowness() -> u64 {
    std::env::var("PODNEST_TEST_SLOW").map_or(1, |times| times.parse().unwrap())
}

/// `World::finish`, which gives up after some minutes.
pub async fn patiently(world: &World) {
    let end = Instant::now() + Duration::from_secs(150 * slowness());
    loop {
        world.work.look().await.unwrap();
        let open = jobs::Entity::find()
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .filter(jobs::Column::RunAt.lte(world.cx.clock.now_ms()))
            .all(world.cx.db.read())
            .await
            .unwrap();
        if open.is_empty() {
            return;
        }
        assert!(Instant::now() < end, "still open: {open:?}");
        sleep(Duration::from_millis(100)).await;
    }
}

pub fn try_docker(args: &[&str]) -> Result<String, String> {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
    if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
}

fn docker(args: &[&str]) -> String {
    try_docker(args).unwrap_or_else(|error| panic!("docker {args:?}: {error}"))
}

impl Lab {
    /// Servers 1 to `count`, all managers of one Swarm.
    pub async fn start(count: usize) -> Self {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/lab");
        // Set where it was brought along already, such as in a virtual machine.
        if std::env::var("PODNEST_TEST_LAB_IMAGE").is_err() {
            let ca = "id=ca,src=/etc/ssl/certs/ca-certificates.crt";
            docker(&["build", "-q", "--secret", ca, "-t", IMAGE, folder.to_str().unwrap()]);
        }
        let net = format!("172.30.{}", std::process::id() % 250);
        let id = format!("podnest-test-{}", new_id("lab"));
        docker(&["network", "create", "--subnet", &format!("{net}.0/24"), &id]);
        let images = tempfile::tempdir().unwrap();
        let mut lab = Self { id, net, key: Secret::from(""), count, images };
        for image in READY {
            if try_docker(&["image", "inspect", image]).is_err() {
                docker(&["pull", "-q", image]);
            }
        }
        let tar = lab.images.path().join("images.tar");
        docker(&[&["save", "-o", tar.to_str().unwrap()][..], &READY].concat());
        for number in 1..=count {
            let (name, address) = (lab.name(number), lab.address(number));
            docker(&[
                "run",
                "-d",
                "--privileged",
                "--name",
                &name,
                "--hostname",
                &format!("s{number}"),
                "--network",
                &lab.id,
                "--ip",
                &address,
                "-e",
                "DOCKER_TLS_CERTDIR=",
                // A network that opens everything has a certificate of its own.
                "-v",
                "/etc/ssl/certs/ca-certificates.crt:/etc/ssl/certs/ca-certificates.crt:ro",
                "-v",
                &format!("{}:/images.tar:ro", tar.display()),
                "-v",
                &format!("{FIREWALL}:/podnest-firewall:ro"),
                IMAGE,
                "sh",
                "-c",
                "/usr/sbin/sshd; exec dockerd-entrypoint.sh dockerd -H unix:///var/run/docker.sock \
                 --default-address-pool base=192.168.0.0/16,size=24",
            ]);
        }
        for number in 1..=count {
            lab.wait_for_docker(number).await;
            lab.sh(number, "docker load -qi /images.tar && sh /podnest-firewall");
        }
        lab.key = Secret::from(lab.sh(1, "cat /client") + "\n");
        let first = lab.address(1);
        lab.sh(1, &format!("docker swarm init --advertise-addr {first}"));
        let token = lab.sh(1, "docker swarm join-token -q manager");
        for number in 2..=count {
            lab.sh(number, &format!("docker swarm join --token {token} {first}:2377"));
        }
        lab
    }

    async fn wait_for_docker(&self, number: usize) {
        self.until(60, "Docker starts", || self.try_sh(number, "docker info").is_ok()).await;
    }

    pub fn name(&self, number: usize) -> String {
        format!("{}-{number}", self.id)
    }

    pub fn address(&self, number: usize) -> String {
        format!("{}.{}", self.net, 10 + number)
    }

    pub fn try_sh(&self, number: usize, script: &str) -> Result<String, String> {
        try_docker(&["exec", &self.name(number), "sh", "-c", script])
    }

    pub fn sh(&self, number: usize, script: &str) -> String {
        self.try_sh(number, script).unwrap_or_else(|error| panic!("{number}: {script}: {error}"))
    }

    /// The containers of a service in the Swarm on one server.
    pub fn containers(&self, number: usize, service: &str) -> Vec<String> {
        let filter = format!("docker ps -q --filter label=dev.podnest.swarm={service}");
        self.sh(number, &filter).split_whitespace().map(str::to_owned).collect()
    }

    /// Like pulling its plug.
    pub fn kill(&self, number: usize) {
        docker(&["kill", &self.name(number)]);
    }

    pub async fn back(&self, number: usize) {
        docker(&["start", &self.name(number)]);
        self.wait_for_docker(number).await;
        self.sh(number, "/usr/local/lib/podnest/podnest-firewall");
    }

    pub async fn until(&self, seconds: u64, what: &str, is_so: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(seconds * slowness());
        while !is_so() {
            assert!(Instant::now() < end, "not in {seconds} seconds: {what}");
            sleep(Duration::from_millis(300)).await;
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        if std::env::var("PODNEST_TEST_KEEP").is_ok() {
            return;
        }
        for number in 1..=self.count {
            try_docker(&["rm", "-fv", &self.name(number)]).ok();
        }
        try_docker(&["network", "rm", &self.id]).ok();
    }
}
