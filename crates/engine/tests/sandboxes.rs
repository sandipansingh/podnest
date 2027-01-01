//! Sandboxes in real containers, with code that tries to get out or to use too much. They need
//! Docker. If it has gVisor under the name `runsc`, all of them run with it.

mod world;

use std::{
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

use podnest_actions::areas::sandboxes::{
    ChangeSandboxRules, CreateSandbox, RunInSandbox, SandboxRules, SandboxSpec, StopSandbox, Work,
};
use podnest_db::{
    entities::{jobs, sandbox_runs, sandboxes},
    kinds::{SandboxRunState as State, SandboxState},
    queue::JobKind,
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use podnest_engine::sandboxes::tidy;
use tokio::{sync::MutexGuard, time::sleep};
use world::{World, docker, run, runs};

const IMAGE: &str = "alpine:3.22";

fn container(id: &str) -> String {
    format!("podnest-{id}")
}

fn gvisor() -> bool {
    docker(&["info", "-f", "{{json .Runtimes}}"]).contains("\"runsc\"")
}

/// gVisor itself needs some of it.
fn memory() -> i64 {
    if gvisor() { 512 } else { 128 }
}

/// Removes what a test leaves when it fails.
///
/// One at a time, because an install removes every sandbox of the computer that it does not know.
struct Sandboxes(World, Mutex<Vec<String>>, #[allow(dead_code)] MutexGuard<'static, ()>);

static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

impl std::ops::Deref for Sandboxes {
    type Target = World;
    fn deref(&self) -> &World {
        &self.0
    }
}

impl Drop for Sandboxes {
    fn drop(&mut self) {
        for id in self.1.lock().unwrap().iter() {
            let name = container(id);
            let _ = Command::new("docker").args(["rm", "-f", "-v", &name]).output();
            let _ = Command::new("docker").args(["network", "rm", &name]).output();
        }
    }
}

impl Sandboxes {
    async fn new() -> Self {
        let world = Self(World::new().await, Mutex::default(), ALONE.lock().await);
        world.rules(|_| {}).await;
        world
    }

    async fn rules(&self, edit: impl FnOnce(&mut SandboxRules)) {
        let mut rules =
            SandboxRules { enabled: true, images: vec![IMAGE.into()], ..Default::default() };
        edit(&mut rules);
        self.act(ChangeSandboxRules { rules }).await;
    }

    async fn sandbox(&self, spec: SandboxSpec) -> String {
        let id = self.act(CreateSandbox::new(&self.team.id, spec)).await.id;
        self.1.lock().unwrap().push(id.clone());
        self.finish().await;
        id
    }

    async fn ready(&self) -> String {
        let id = self.sandbox(SandboxSpec { memory_mb: memory(), ..Default::default() }).await;
        let row = self.row(&id).await;
        assert_eq!(row.state, SandboxState::Running, "{row:?}");
        assert_eq!(row.isolation.as_deref(), Some(if gvisor() { "gvisor" } else { "container" }));
        id
    }

    async fn row(&self, id: &str) -> sandboxes::Model {
        sandboxes::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn run_row(&self, id: &str) -> sandbox_runs::Model {
        sandbox_runs::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn work(&self, sandbox: &str, work: Work) -> sandbox_runs::Model {
        let row = self.row(sandbox).await;
        assert_eq!(row.state, SandboxState::Running, "before {work:?}: {row:?}");
        let id = self.act(RunInSandbox::new(sandbox, work)).await.id;
        self.finish().await;
        self.run_row(&id).await
    }

    async fn sh(&self, sandbox: &str, command: &str) -> sandbox_runs::Model {
        self.sh_for(sandbox, command, 20).await
    }

    async fn sh_for(&self, sandbox: &str, command: &str, seconds: i64) -> sandbox_runs::Model {
        self.work(sandbox, Work::Command { command: command.into(), seconds }).await
    }

    /// What a command wrote that must work.
    async fn says(&self, sandbox: &str, command: &str) -> String {
        let run = self.sh(sandbox, command).await;
        assert_eq!(run.state, State::Done, "{command}: {run:?}");
        run.output.unwrap()
    }

    async fn stop(&self, sandbox: &str) {
        self.act(StopSandbox { id: sandbox.into() }).await;
        self.finish().await;
        self.is_gone(sandbox).await;
    }

    /// For what may end the whole sandbox. If it did not, it still works.
    async fn stop_or_gone(&self, sandbox: &str) {
        tidy(&self.engine, "srv_local").await.unwrap();
        if self.row(sandbox).await.state == SandboxState::Running {
            assert_eq!(self.says(sandbox, "echo alive").await, "alive");
            self.stop(sandbox).await;
        } else {
            self.is_gone(sandbox).await;
        }
    }

    async fn is_gone(&self, sandbox: &str) {
        let row = self.row(sandbox).await;
        assert_eq!(row.state, SandboxState::Ended, "{row:?}");
        assert_eq!(runs(&container(sandbox)), None);
        let label = format!("label=dev.podnest.sandbox={sandbox}");
        assert_eq!(docker(&["network", "ls", "-q", "--filter", &label]), "");
    }
}

#[test]
fn commands_run_and_files_go_in_and_out() {
    run(async {
        let world = Sandboxes::new().await;
        let sandbox = world.ready().await;
        assert_eq!(world.says(&sandbox, "pwd; echo hello").await, "/workspace\nhello");
        let failed = world.sh(&sandbox, "echo no >&2; exit 3").await;
        assert_eq!((failed.state, failed.exit_code), (State::Failed, Some(3)));
        assert_eq!(failed.output.as_deref(), Some("no"));

        let odd = "a dir/-n 'x' $(id).txt";
        let written = world.work(&sandbox, Work::write(odd, "Grüße\n".as_bytes())).await;
        assert_eq!((written.state, written.input), (State::Done, None), "{:?}", written.message);
        let read = world.work(&sandbox, Work::Read { path: odd.into() }).await;
        assert_eq!((read.output.as_deref(), read.is_base64), (Some("Grüße\n"), false));

        let all: Vec<u8> = (0..1024 * 1024).map(|at| at as u8).collect();
        world.work(&sandbox, Work::write("large", &all)).await;
        let sum = world.says(&sandbox, "wc -c < large; tail -c 1 large | od -An -tu1").await;
        assert_eq!(sum.split_whitespace().collect::<Vec<_>>(), ["1048576", "255"]);
        let read = world.work(&sandbox, Work::Read { path: "large".into() }).await;
        assert!(read.is_base64 && read.state == State::Done);
        assert_eq!(read.output.unwrap().len(), (1024 * 1024usize).div_ceil(3) * 4);

        world.says(&sandbox, "echo x >> large; mkfifo pipe").await;
        for (path, message) in [
            ("large", "more than 1 MB"),
            ("missing", "No such file"),
            ("/workspace/a dir", "did not work"),
        ] {
            let read = world.work(&sandbox, Work::Read { path: path.into() }).await;
            let said = read.message.unwrap();
            assert!(read.state == State::Failed && said.contains(message), "{path}: {said}");
        }
        let refused = world.work(&sandbox, Work::write("/etc/passwd", b"x")).await;
        assert_eq!(refused.state, State::Failed);

        // Something left in the background goes on, and holds up nothing.
        let start = Instant::now();
        world.says(&sandbox, "(sleep 2; echo late > late) & echo started").await;
        assert!(start.elapsed() < Duration::from_secs(2));
        sleep(Duration::from_secs(3)).await;
        assert_eq!(world.says(&sandbox, "cat late").await, "late");
        world.stop(&sandbox).await;
        // A stopped one keeps what commands wrote for a while, but no files.
        assert_eq!(world.run_row(&failed.id).await.output.as_deref(), Some("no"));
        assert_eq!(world.run_row(&read.id).await.output, None);
    });
}

#[test]
fn code_in_a_sandbox_has_no_rights_and_reaches_nothing() {
    run(async {
        let world = Sandboxes::new().await;
        let (sandbox, other) = (world.ready().await, world.ready().await);
        let user = world.says(&sandbox, "id -u").await;
        assert!(user.parse::<u32>().unwrap() >= 1_000_000);
        assert_ne!(user, world.says(&other, "id -u").await);
        let status = world.says(&sandbox, "cat /proc/self/status").await;
        for line in status.lines().filter(|line| line.starts_with("Cap")) {
            assert!(line.ends_with("0000000000000000"), "{line}");
        }
        if !gvisor() {
            assert!(
                status.contains("NoNewPrivs:\t1") && status.contains("Seccomp:\t2"),
                "{status}"
            );
        }
        // Only itself.
        assert_eq!(world.says(&sandbox, "ls /sys/class/net 2>/dev/null || echo lo").await, "lo");
        for command in [
            "wget -T 2 -O- http://1.1.1.1/",
            "nslookup example.com",
            "touch /x",
            "touch /etc/x",
            "touch /var/x",
            "touch /sys/x",
            "echo 1 > /proc/sys/kernel/printk",
            "mount -t tmpfs none /mnt",
            "chroot / true",
            "ls /var/run/docker.sock",
            "ls /run/podnest",
            // It must not stop the process that ends the sandbox.
            "kill -9 1",
            "kill -9 $(pgrep -o sleep)",
            "su -c true",
        ] {
            let run = world.sh(&sandbox, command).await;
            assert_eq!(run.state, State::Failed, "{command}: {run:?}");
        }
        // Nothing of Podnest is told.
        let env = world.says(&sandbox, "env").await.to_lowercase();
        assert!(!env.contains("podnest") && env.contains("home=/workspace"), "{env}");

        let seen = docker(&["inspect", &container(&sandbox)]);
        let seen: serde_json::Value = serde_json::from_str(&seen).unwrap();
        let (host, seen) = (&seen[0]["HostConfig"], &seen[0]);
        assert_eq!(seen["Mounts"], serde_json::json!([]));
        assert_eq!(host["CapDrop"], serde_json::json!(["ALL"]));
        assert_eq!((&host["Privileged"], &host["ReadonlyRootfs"]), (&false.into(), &true.into()));
        assert_eq!((&host["AutoRemove"], &host["NetworkMode"]), (&true.into(), &"none".into()));
        assert_eq!(host["RestartPolicy"]["Name"], "no");
        assert_eq!(seen["Args"][3], (15 * 60 + 30).to_string());
        world.stop(&sandbox).await;
        world.stop(&other).await;
    });
}

#[test]
fn code_that_uses_too_much_is_stopped() {
    run(async {
        let world = Sandboxes::new().await;
        let sandbox = world.ready().await;

        // Time, also for what ignores a friendly signal and hides in the background.
        let command = "trap '' TERM INT HUP; (while :; do :; done) & while :; do :; done";
        let start = Instant::now();
        let slow = world.sh_for(&sandbox, command, 2).await;
        assert!(slow.message.unwrap().contains("longer than 2 seconds"));
        assert!(start.elapsed() < Duration::from_secs(20));
        // A killed process stays listed until it gets the processor once more, and these have used up
        // what the sandbox may use. They must still go.
        let killed = Instant::now();
        loop {
            let left = docker(&["top", &container(&sandbox)]);
            if !left.contains("while") {
                break;
            }
            assert!(killed.elapsed() < Duration::from_secs(5), "{left}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Output.
        let much = world.sh(&sandbox, "yes").await;
        assert!(much.message.unwrap().contains("10 MB"));
        assert!(much.output.unwrap().len() < 40_000);

        // The disk is in memory, and small. So is the number of files.
        let full = world.sh(&sandbox, "cat /dev/zero > zero").await;
        assert_eq!(full.state, State::Failed);
        let size = world.says(&sandbox, "wc -c < zero; rm zero").await;
        assert!(size.parse::<u64>().unwrap() <= memory() as u64 * 512 * 1024, "{size}");
        if !gvisor() {
            let many = "i=0; while [ $i -lt 30000 ]; do : > f$i || exit 9; i=$((i+1)); done";
            let many = world.sh(&sandbox, many).await;
            assert_ne!(many.exit_code, Some(0));
            world.says(&sandbox, "rm -rf /workspace/f*  || find . -name 'f*' -delete").await;
        }

        // A pipe that nobody writes to.
        world.says(&sandbox, "mkfifo pipe").await;
        world.stop(&sandbox).await;

        // Processes. It may end the sandbox, but never anything else.
        let sandbox = world.ready().await;
        let bomb = world.sh_for(&sandbox, "b() { b | b & }; b; sleep 60", 5).await;
        assert_eq!(bomb.state, State::Failed);
        world.stop_or_gone(&sandbox).await;

        // Memory.
        let sandbox = world.ready().await;
        let hog = world.sh(&sandbox, "tail /dev/zero").await;
        assert_eq!(hog.state, State::Failed, "{hog:?}");
        world.stop_or_gone(&sandbox).await;
    });
}

#[test]
fn a_sandbox_always_ends() {
    run(async {
        let world = Sandboxes::new().await;
        // Its time.
        let sandbox = world.sandbox(SandboxSpec { minutes: 2, ..Default::default() }).await;
        tidy(&world.engine, "srv_local").await.unwrap();
        assert_eq!(world.row(&sandbox).await.state, SandboxState::Running);
        world.team.clock.advance(Duration::from_secs(121));
        tidy(&world.engine, "srv_local").await.unwrap();
        world.is_gone(&sandbox).await;
        assert!(world.row(&sandbox).await.message.unwrap().contains("time"));

        // By itself, without Podnest. Its first process waits for only one thing.
        let sandbox = world.ready().await;
        docker(&[
            "exec",
            "-u",
            "65533",
            &container(&sandbox),
            "sh",
            "-c",
            "kill $(pgrep -o sleep)",
        ]);
        let start = Instant::now();
        while runs(&container(&sandbox)).is_some() {
            assert!(start.elapsed() < Duration::from_secs(20), "it did not end");
            sleep(Duration::from_millis(200)).await;
        }
        tidy(&world.engine, "srv_local").await.unwrap();
        world.is_gone(&sandbox).await;

        // A stop does not wait for the command that runs, and what waits is told.
        let sandbox = world.ready().await;
        let long = Work::Command { command: "sleep 100".into(), seconds: 200 };
        let first = world.act(RunInSandbox::new(&sandbox, long.clone())).await.id;
        let second = world.act(RunInSandbox::new(&sandbox, long)).await.id;
        world.work.look().await.unwrap();
        sleep(Duration::from_secs(1)).await;
        let start = Instant::now();
        world.stop(&sandbox).await;
        assert!(start.elapsed() < Duration::from_secs(30));
        for run in [first, second] {
            let run = world.run_row(&run).await;
            assert!(run.state == State::Failed && run.message.is_some(), "{run:?}");
        }

        // Turning them off ends all, and takes the images away.
        let sandbox = world.ready().await;
        world.rules(|rules| rules.enabled = false).await;
        world.finish().await;
        tidy(&world.engine, "srv_local").await.unwrap();
        world.is_gone(&sandbox).await;
        // The rows of jobs do not stay for ever.
        world.team.clock.advance(Duration::from_secs(25 * 3600));
        world.work.look().await.unwrap();
    });
}

#[test]
fn nothing_stays_after_a_crash() {
    run(async {
        let mut world = Sandboxes::new().await;
        let sandbox = world.ready().await;
        let counts = Work::Command { command: "echo x >> count; sleep 100".into(), seconds: 200 };
        let id = world.act(RunInSandbox::new(&sandbox, counts)).await.id;
        world.work.look().await.unwrap();
        while world.run_row(&id).await.state != State::Running {
            sleep(Duration::from_millis(50)).await;
        }
        sleep(Duration::from_secs(1)).await;
        world.0.restart_engine();
        world.team.clock.advance(Duration::from_secs(120));
        podnest_db::queue::recover(&world.cx.db, &*world.cx.clock, "srv_local").await.unwrap();
        world.finish().await;
        // It was stopped, and did not run again.
        assert!(world.run_row(&id).await.message.unwrap().contains("restarted"));
        assert_eq!(world.says(&sandbox, "wc -l < count; pgrep sleep | wc -l").await, "1\n1");

        // A backup of the database came back that does not know the sandbox.
        let tx = world.cx.db.begin_write().await.unwrap();
        sandboxes::Entity::delete_by_id(&sandbox).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let network = container("sbx_gone");
        let label = "dev.podnest.sandbox=sbx_gone";
        docker(&["network", "create", "--label", label, &network]);
        // This one only has the label.
        let other = container("caddy-of-a-test");
        let label = "dev.podnest.sandbox=caddy-of-a-test";
        docker(&["network", "create", "--label", label, &other]);
        tidy(&world.engine, "srv_local").await.unwrap();
        docker(&["network", "rm", &other]);
        assert_eq!(runs(&container(&sandbox)), None);
        assert_eq!(docker(&["network", "ls", "-q", "--filter", &format!("name={network}")]), "");
        let jobs = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Sandbox));
        assert!(jobs.count(world.cx.db.read()).await.unwrap() > 0);
    });
}

#[test]
fn what_cannot_be_safe_does_not_start() {
    run(async {
        let world = Sandboxes::new().await;
        // This machine has no firewall of Podnest.
        let open = world.sandbox(SandboxSpec { internet: true, ..Default::default() }).await;
        world.is_gone(&open).await;
        let why = world.row(&open).await.message.unwrap();
        assert!(why.contains("firewall is not active"), "{why}");

        if !gvisor() {
            world.rules(|rules| rules.only_gvisor = true).await;
            let id = world.sandbox(SandboxSpec::default()).await;
            world.is_gone(&id).await;
            assert!(world.row(&id).await.message.unwrap().contains("gVisor"));
        }

        // Its volumes would be on the disk of the server.
        world.rules(|rules| rules.images = vec!["postgres:17-alpine".into()]).await;
        let id = world.sandbox(SandboxSpec::default()).await;
        world.is_gone(&id).await;
        assert!(world.row(&id).await.message.unwrap().contains("volumes"));
        world.rules(|rules| rules.enabled = false).await;
        world.finish().await;
    });
}

/// `sudo sh install/server/podnest-firewall` first, and `… remove` after it.
#[test]
#[ignore = "needs the firewall of Podnest on this computer"]
fn with_internet_it_reaches_the_internet_and_nothing_else() {
    run(async {
        let world = Sandboxes::new().await;
        let new = SandboxSpec { internet: true, ..Default::default() };
        let (one, two) = (world.sandbox(new.clone()).await, world.sandbox(new).await);
        for id in [&one, &two] {
            let row = world.row(id).await;
            assert_eq!(row.state, SandboxState::Running, "{row:?}");
        }
        let subnet = |row: sandboxes::Model| row.network_subnet.unwrap();
        let (own, other) = (subnet(world.row(&one).await), subnet(world.row(&two).await));
        assert_ne!(own, other);
        let first = |subnet: &str| subnet.replace("/26", "").rsplit_once('.').unwrap().0.to_owned();
        let last = |subnet: &str| {
            subnet.replace("/26", "").rsplit_once('.').unwrap().1.parse::<u8>().unwrap()
        };
        // Names are looked up at a server on the internet.
        let found = world.says(&one, "nslookup example.com").await;
        assert!(found.contains("Name:"), "{found}");
        let server = format!("{}.{}", first(&own), last(&own) + 1);
        let neighbor = format!("{}.{}", first(&other), last(&other) + 2);
        for address in [&server, &neighbor, "169.254.169.254", "10.0.0.1", "172.17.0.1"] {
            let said = world.sh(&one, &format!("nc -w 2 {address} 22 </dev/null")).await;
            let output = said.output.unwrap_or_default();
            assert!(
                said.exit_code != Some(0) && !output.contains("refused"),
                "{address}: {output}"
            );
        }
        world.stop(&one).await;
        world.stop(&two).await;
    });
}
