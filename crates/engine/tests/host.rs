//! Tests with a real Docker. Everything a test makes is removed when it ends.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use futures_util::{StreamExt, TryStreamExt, stream::BoxStream};
use podnest_core::{
    Config, ContainerCommand, ContainerSpec, Error, Extras, HealthTest, LogLine, Mount, Port,
    Result, Secret, Stream, TestClock, VolumeOwner, VolumeOwners, VolumePart, new_id,
};
use podnest_db::{
    Db,
    entities::jobs,
    kinds::{JobKind, JobState},
    queue::{self, NewJob},
    sea_orm::{ConnectionTrait, EntityTrait},
};
use podnest_engine::{
    host::{
        BoxRead, CHECK, ContainerState, ContainerUsage, DiskSpace, ENVIRONMENT, ExecOutput, Health,
        Host, LocalHost, MANAGED, ServerUsage, SpaceOf,
    },
    monitoring::Hosts,
    network::{BUILDS, Reach, bridge_name, ensure_builds, network_name, next_subnet},
    start::{self, Look},
};
use podnest_integrations::registries::Login;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};
use tokio_util::sync::CancellationToken;

const IMAGE: &str = "busybox:1.37";
const BRIDGE: &str = r#"{{index .Options "com.docker.network.bridge.name"}}"#;
const DOCKER: &str = "/var/run/docker.sock";

fn try_docker(args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new("docker").args(args).output().expect("the docker command");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn docker(args: &[&str]) -> String {
    try_docker(args).unwrap_or_else(|error| panic!("docker {args:?}: {error}"))
}

fn inspect(id: &str, format: &str) -> String {
    docker(&["inspect", "--format", format, id])
}

fn config(folder: &Path) -> Config {
    Config {
        data_dir: folder.join("data"),
        database_url: format!("sqlite://{}/data/podnest.db", folder.display()),
        web_addr: "127.0.0.1:0".parse().unwrap(),
        engine_socket: folder.join("engine.sock"),
        caddy_socket: folder.join("caddy.sock"),
        ..Config::default()
    }
}

fn local() -> LocalHost {
    if try_docker(&["image", "inspect", IMAGE]).is_err() {
        docker(&["pull", "-q", IMAGE]);
    }
    LocalHost::new(DOCKER.into(), &config(Path::new("/srv/podnest-test")))
}

/// An environment with its network. Dropping it removes its containers, volumes and network.
struct Env {
    id: String,
    subnet: String,
}

impl Env {
    async fn new(host: &LocalHost) -> Self {
        let id = new_id("env");
        // Tests run side by side, so another one may take the same range in between.
        for _ in 0..200 {
            let subnet = next_subnet(&taken_subnets(), Reach::Internet).unwrap();
            match host.ensure_network(&id, &subnet).await {
                Ok(()) => return Self { id, subnet },
                Err(Error::Conflict { .. }) => {}
                Err(error) => panic!("{error}"),
            }
        }
        panic!("no free range");
    }

    fn spec(&self, name: &str, script: &str) -> ContainerSpec {
        ContainerSpec {
            name: format!("{name}-{}", &self.id[self.id.len() - 10..]),
            image: IMAGE.into(),
            command: Some(vec!["sh".into(), "-c".into(), script.into()]),
            environment_id: self.id.clone(),
            aliases: vec![name.into()],
            memory_mb: 64,
            ..Default::default()
        }
    }

    /// A container that answers "hello" on port 8080.
    fn web(&self, name: &str) -> ContainerSpec {
        self.spec(name, "mkdir /www; echo hello > /www/index.html; exec httpd -f -p 8080 -h /www")
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let label = format!("label={ENVIRONMENT}={}", self.id);
        for (list, remove) in [
            (vec!["ps", "-aq"], vec!["rm", "-fv"]),
            (vec!["volume", "ls", "-q"], vec!["volume", "rm"]),
            (vec!["network", "ls", "-q"], vec!["network", "rm"]),
        ] {
            let list = [list, vec!["--filter", &label]].concat();
            for id in try_docker(&list).unwrap_or_default().lines() {
                try_docker(&[remove.clone(), vec![id]].concat()).ok();
            }
        }
    }
}

/// Removes something of a test that Podnest did not make.
struct Foreign(&'static [&'static str], String);

impl Drop for Foreign {
    fn drop(&mut self) {
        try_docker(&[self.0, &[self.1.as_str()]].concat()).ok();
    }
}

fn taken_subnets() -> Vec<String> {
    let ids = docker(&["network", "ls", "-q"]);
    let format = "{{range .IPAM.Config}}{{.Subnet}} {{end}}";
    // It fails when a network of another test is gone by now, but still prints the others.
    let out = Command::new("docker")
        .args(["network", "inspect", "--format", format])
        .args(ids.lines())
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().split_whitespace().map(str::to_owned).collect()
}

async fn sh(host: &LocalHost, id: &str, script: &str) -> ExecOutput {
    host.exec(id, &["sh".into(), "-c".into(), script.into()]).await.unwrap()
}

async fn fetch(host: &LocalHost, from: &str, address: &str) -> std::result::Result<String, String> {
    let out = sh(host, from, &format!("wget -q -T 3 -O - http://{address}/")).await;
    if out.exit_code == 0 {
        Ok(String::from_utf8(out.out).unwrap().trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.err).into_owned())
    }
}

async fn eventually(what: &str, seconds: u64, check: impl AsyncFn() -> bool) {
    let (start, limit) = (Instant::now(), Duration::from_secs(seconds));
    while !check().await {
        assert!(start.elapsed() < limit, "{what}: not within {limit:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn stopped(host: &LocalHost, id: &str) -> ContainerState {
    eventually("it stops", 20, async || !host.state(id).await.unwrap().unwrap().running).await;
    host.state(id).await.unwrap().unwrap()
}

fn address(id: &str) -> String {
    inspect(id, "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}")
}

// ---- Networks ----

#[tokio::test]
async fn environments_cannot_reach_each_other() {
    let host = local();
    let (a, b) = (Env::new(&host).await, Env::new(&host).await);
    let client = host.start(&a.spec("client", "sleep 300")).await.unwrap();
    let neighbour = host.start(&a.web("shop")).await.unwrap();
    let stranger_spec = b.web("other");
    let stranger = host.start(&stranger_spec).await.unwrap();

    eventually("the neighbour answers", 10, async || {
        fetch(&host, &client, "shop:8080").await.as_deref() == Ok("hello")
    })
    .await;
    let neighbour = format!("{}:8080", address(&neighbour));
    assert_eq!(fetch(&host, &client, &neighbour).await.unwrap(), "hello");
    // The other one does answer, only not to this environment.
    eventually("the stranger answers itself", 10, async || {
        fetch(&host, &stranger, "127.0.0.1:8080").await.is_ok()
    })
    .await;
    for name in [address(&stranger), "other".into(), stranger_spec.name] {
        fetch(&host, &client, &format!("{name}:8080")).await.expect_err(&name);
    }
}

#[tokio::test]
async fn apps_cannot_reach_podnest() {
    let host = local();
    let env = Env::new(&host).await;

    // `web` as it is installed: in Podnest's own network, and on the server only at 127.0.0.1.
    let own = new_id("podnest-test");
    docker(&["network", "create", &own]);
    let _network = Foreign(&["network", "rm"], own.clone());
    let script = "mkdir /www; echo web > /www/index.html; exec httpd -f -p 3000 -h /www";
    let run = ["run", "-d", "--name", &own, "--network", &own, "-p", "127.0.0.1::3000"];
    let web = docker(&[&run[..], &[IMAGE, "sh", "-c", script]].concat());
    let _web = Foreign(&["rm", "-f"], web.clone());
    let port = docker(&["port", &web, "3000/tcp"]).rsplit(':').next().unwrap().to_owned();

    let app = host.start(&env.spec("app", "sleep 300")).await.unwrap();
    let gateway = inspect(&app, "{{range .NetworkSettings.Networks}}{{.Gateway}}{{end}}");
    for address in [
        format!("{}:3000", address(&web)),
        format!("{own}:3000"),
        format!("{gateway}:3000"),
        format!("{gateway}:{port}"),
    ] {
        fetch(&host, &app, &address).await.expect_err(&address);
    }
    for path in ["/run/podnest", "/run/caddy", DOCKER, "/run/docker.sock"] {
        assert_ne!(sh(&host, &app, &format!("test -e {path}")).await.exit_code, 0, "{path}");
    }

    // Asking for them does not help either.
    for source in ["/run/podnest", "/run/podnest/engine.sock", DOCKER, "/srv/podnest-test/data"] {
        let mut spec = env.spec("spy", "sleep 300");
        spec.server_folders = true;
        spec.mounts = vec![Mount { source: source.into(), target: "/x".into(), read_only: true }];
        assert_eq!(host.start(&spec).await.unwrap_err().code(), "invalid", "{source}");
        assert_eq!(host.state(&spec.name).await.unwrap(), None);
    }
}

#[tokio::test]
async fn an_app_cannot_take_the_address_of_another() {
    let host = local();
    let env = Env::new(&host).await;
    // Docker would prefer these over the real ones when Caddy looks for "<container>.<network>".
    for alias in ["my-shop.podnest-env_a", "podnest-web.podnest", "podnest-web", ""] {
        let mut spec = env.spec("spy", "sleep 300");
        spec.aliases = vec![alias.into()];
        assert_eq!(host.start(&spec).await.unwrap_err().code(), "invalid", "{alias}");
        assert_eq!(host.state(&spec.name).await.unwrap(), None);
    }
    for name in ["my-shop.podnest-env_a", "podnest-web", ""] {
        let spec = ContainerSpec { name: name.into(), ..env.spec("spy", "sleep 300") };
        assert_eq!(host.start(&spec).await.unwrap_err().code(), "invalid", "{name}");
    }
}

#[tokio::test]
async fn forty_environments_fit() {
    let host = local();
    let mut all = Vec::new();
    for _ in 0..40 {
        all.push(Env::new(&host).await);
    }
    let subnets: BTreeSet<&str> = all.iter().map(|env| env.subnet.as_str()).collect();
    assert_eq!(subnets.len(), 40);
    for env in &all {
        let format = "{{(index .IPAM.Config 0).Subnet}} {{index .Labels \"dev.podnest.managed\"}}";
        let got = docker(&["network", "inspect", "--format", format, &network_name(&env.id)]);
        assert_eq!(got, format!("{} true", env.subnet));
    }
}

#[tokio::test]
async fn builds_have_a_network_that_never_reaches_the_private_one() {
    let docker = bollard::Docker::connect_with_defaults().unwrap();
    for _ in 0..2 {
        ensure_builds(&docker).await.unwrap();
        assert_eq!(inspect(BUILDS, BRIDGE), "podnest-x511");
    }
    // Unless a build test uses it right now.
    try_docker(&["network", "rm", BUILDS]).ok();
}

#[tokio::test]
async fn making_a_network_twice_changes_nothing() {
    let host = local();
    let env = Env::new(&host).await;
    let id = inspect(&network_name(&env.id), "{{.Id}}");
    host.ensure_network(&env.id, &env.subnet).await.unwrap();
    assert_eq!(inspect(&network_name(&env.id), "{{.Id}}"), id);
    // The firewall goes by the name of the bridge.
    assert_eq!(inspect(&network_name(&env.id), BRIDGE), bridge_name(&env.subnet).unwrap());
    // It has no rules for IPv6.
    assert_eq!(inspect(&network_name(&env.id), "{{.EnableIPv6}}"), "false");

    let error = host.ensure_network(&env.id, "10.211.255.192/26").await.unwrap_err();
    assert_eq!(error.code(), "conflict", "{error}");
    let error = host.ensure_network(&new_id("env"), &env.subnet).await.unwrap_err();
    assert_eq!(error.code(), "conflict", "{error}");
}

// ---- Containers ----

#[tokio::test]
async fn containers_run_without_extra_rights() {
    let host = local();
    let env = Env::new(&host).await;
    let mut spec = env.spec("app", "sleep 300");
    spec.cpu_milli = Some(500);
    let id = host.start(&spec).await.unwrap();

    let get = |field: &str| inspect(&id, &format!("{{{{json .HostConfig.{field}}}}}"));
    assert!(get("SecurityOpt").contains("no-new-privileges"));
    assert_eq!(get("Privileged"), "false");
    assert_eq!(get("Memory"), (64 * 1024 * 1024).to_string());
    assert_eq!(get("NanoCpus"), "500000000");
    assert_ne!(get("PidsLimit"), "null");
    assert!(matches!(get("PortBindings").as_str(), "{}" | "null"));
    assert!(!docker(&["inspect", &id]).contains("docker.sock"));
    let status = sh(&host, &id, "grep NoNewPrivs /proc/self/status").await;
    assert!(String::from_utf8(status.out).unwrap().ends_with("1\n"));

    // Without a limit one app could take the whole server's memory.
    let spec = ContainerSpec { memory_mb: 0, ..env.spec("greedy", "sleep 300") };
    assert_eq!(host.start(&spec).await.unwrap_err().code(), "invalid");
}

#[tokio::test]
async fn a_name_never_means_the_id_of_another_container() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("app", "sleep 300")).await.unwrap();
    for start in [&id[..2], &id[..12]] {
        assert_eq!(host.state(start).await.unwrap(), None, "{start}");
        assert!(host.exec(start, &["true".to_owned()]).await.is_err(), "{start}");
        assert!(host.stop(start, Duration::ZERO).await.is_err(), "{start}");
        host.remove(start).await.unwrap();
    }
    assert!(host.state(&id).await.unwrap().unwrap().running);
    // A character that starts the IDs of two containers.
    let mut starts: Vec<String> = vec![id];
    for n in 0..16 {
        let next = host.start(&env.spec(&format!("app{n}"), "sleep 300")).await.unwrap();
        if let Some(same) = starts.iter().find(|one| one[..1] == next[..1]) {
            assert_eq!(host.state(&same[..1]).await.unwrap(), None);
            return;
        }
        starts.push(next);
    }
    unreachable!("there are only 16 characters");
}

#[tokio::test]
async fn logs_are_limited() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("app", "sleep 300")).await.unwrap();
    let log = inspect(&id, "{{json .HostConfig.LogConfig}}");
    let log: serde_json::Value = serde_json::from_str(&log).unwrap();
    assert_eq!(log["Type"], "json-file");
    assert_eq!(log["Config"], serde_json::json!({ "max-size": "10m", "max-file": "3" }));
}

#[tokio::test]
async fn values_arrive_unchanged() {
    let host = local();
    let env = Env::new(&host).await;
    let mut spec = env.spec("app", "sleep 300");
    let values = ["a\nb", "it's \"$HOME\"", "🎉", ""];
    for (i, value) in values.iter().enumerate() {
        spec.env.insert(format!("V{i}"), Secret::from(*value));
    }
    let id = host.start(&spec).await.unwrap();
    for (i, value) in values.iter().enumerate() {
        let out = sh(&host, &id, &format!("printf '%s.' \"$V{i}\"")).await.out;
        assert_eq!(String::from_utf8(out).unwrap(), format!("{value}."));
    }

    // Docker's own message about a bad name repeats the value.
    for (name, value) in [("", "hunter2"), ("A=B", "hunter2"), ("A", "hunter2\0")] {
        let mut spec = env.spec("bad", "sleep 300");
        spec.env.insert(name.into(), Secret::from(value));
        let error = host.start(&spec).await.unwrap_err();
        assert!(error.code() == "invalid" && !error.to_string().contains("hunter2"), "{error}");
    }
}

#[tokio::test]
async fn state_tells_how_a_container_ended() {
    let host = local();
    let env = Env::new(&host).await;
    let mut spec = env.spec("app", "exit 7");
    spec.labels = BTreeMap::from([
        ("dev.podnest.service".into(), "svc_1".into()),
        (ENVIRONMENT.into(), "env_other".into()),
    ]);
    let id = host.start(&spec).await.unwrap();
    let state = stopped(&host, &id).await;
    assert_eq!((state.id.as_str(), state.name.as_str()), (id.as_str(), spec.name.as_str()));
    assert_eq!((state.exit_code, state.out_of_memory, state.restarts), (Some(7), false, 0));
    assert_eq!(state.labels["dev.podnest.service"], "svc_1");
    assert_eq!(state.labels[MANAGED], "true");
    assert_eq!(state.labels[ENVIRONMENT], env.id);

    let mut spec = env.spec("greedy", "x=aaaaaaaa; while true; do x=$x$x; done");
    spec.memory_mb = 16;
    let greedy = host.start(&spec).await.unwrap();
    let state = stopped(&host, &greedy).await;
    // Docker 28 forgets `out_of_memory` in about 4 of 10 cases. The exit code is always there.
    assert!(state.perhaps_out_of_memory(), "{state:?}");

    let running = host.start(&env.spec("ok", "sleep 300")).await.unwrap();
    let state = host.state(&running).await.unwrap().unwrap();
    assert_eq!((state.running, state.exit_code), (true, None));

    let label = format!("{MANAGED}=true");
    let never = docker(&[
        "create",
        "--label",
        &label,
        "--label",
        &format!("{ENVIRONMENT}={}", env.id),
        IMAGE,
    ]);
    assert_eq!(host.state(&never).await.unwrap().unwrap().exit_code, None);

    assert_eq!(host.state("no-such-container").await.unwrap(), None);
}

#[tokio::test]
async fn a_crashed_app_starts_again_but_a_stopped_one_stays_asleep() {
    let host = local();
    let env = Env::new(&host).await;
    let mut spec = env.spec("app", "sleep 1; exit 1");
    spec.restart = true;
    let id = host.start(&spec).await.unwrap();
    eventually("it starts again", 20, async || {
        host.state(&id).await.unwrap().unwrap().restarts >= 1
    })
    .await;
    // With this rule, Docker also keeps a stopped one asleep after a restart of the server.
    assert_eq!(inspect(&id, "{{.HostConfig.RestartPolicy.Name}}"), "unless-stopped");
    host.stop(&id, Duration::from_secs(1)).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!host.state(&id).await.unwrap().unwrap().running);
}

#[tokio::test]
async fn stopping_waits_for_the_app_and_may_be_repeated() {
    let host = local();
    let env = Env::new(&host).await;
    let polite = "trap 'echo bye; exit 0' TERM; echo ready; while true; do sleep 0.1; done";
    let polite = host.start(&env.spec("polite", polite)).await.unwrap();
    let rude = "trap '' TERM; echo ready; while true; do sleep 1; done";
    let rude = host.start(&env.spec("rude", rude)).await.unwrap();
    for id in [&polite, &rude] {
        let mut lines = host.logs(id, 0, true).await.unwrap();
        assert_eq!(lines.next().await.unwrap().unwrap().text, "ready");
    }

    host.stop(&polite, Duration::from_secs(20)).await.unwrap();
    assert_eq!(host.state(&polite).await.unwrap().unwrap().exit_code, Some(0));
    let start = Instant::now();
    host.stop(&rude, Duration::from_secs(1)).await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(host.state(&rude).await.unwrap().unwrap().exit_code, Some(137));

    host.stop(&polite, Duration::from_secs(1)).await.unwrap();
    host.remove(&polite).await.unwrap();
    host.remove(&polite).await.unwrap();
    assert_eq!(host.state(&polite).await.unwrap(), None);
    let error = host.stop(&polite, Duration::from_secs(1)).await.unwrap_err();
    assert_eq!(error.code(), "not_found");
}

#[tokio::test]
async fn only_podnests_own_containers_can_be_touched() {
    let host = local();
    let env = Env::new(&host).await;
    let own = host.start(&env.spec("app", "sleep 300")).await.unwrap();
    let foreign = docker(&["run", "-d", IMAGE, "sleep", "300"]);
    let _foreign = Foreign(&["rm", "-f"], foreign.clone());

    let ids: Vec<String> = host.list().await.unwrap().into_iter().map(|c| c.id).collect();
    assert!(ids.contains(&own) && !ids.contains(&foreign));
    assert_eq!(host.state(&foreign).await.unwrap(), None);
    host.stop(&foreign, Duration::from_secs(1)).await.unwrap_err();
    host.exec(&foreign, &["true".into()]).await.unwrap_err();
    assert!(host.logs(&foreign, 0, false).await.is_err());
    host.remove(&foreign).await.unwrap();
    assert_eq!(inspect(&foreign, "{{.State.Running}}"), "true");
}

#[tokio::test]
async fn volumes_keep_their_data_and_are_labelled() {
    let host = local();
    let env = Env::new(&host).await;
    let volume = new_id("vol");
    let mut spec = env.spec("db", "echo kept >> /data/file; sleep 300");
    spec.mounts = vec![Mount { source: volume.clone(), target: "/data".into(), read_only: false }];
    let first = host.start(&spec).await.unwrap();
    let format = "{{index .Labels \"dev.podnest.managed\"}}";
    assert_eq!(docker(&["volume", "inspect", "--format", format, &volume]), "true");
    eventually("it writes", 10, async || {
        sh(&host, &first, "cat /data/file").await.out == b"kept\n"
    })
    .await;
    host.remove(&first).await.unwrap();

    spec.mounts[0].read_only = true;
    spec.command = Some(vec!["sleep".into(), "300".into()]);
    let second = host.start(&spec).await.unwrap();
    assert_eq!(sh(&host, &second, "cat /data/file").await.out, b"kept\n");
    assert_ne!(sh(&host, &second, "echo x > /data/file").await.exit_code, 0);
}

/// An image without root, and a volume at a folder that it does not have.
#[tokio::test]
async fn a_program_without_root_can_write_to_a_volume_that_it_owns() {
    let host = local();
    let env = Env::new(&host).await;
    let volume = new_id("vol");
    let wait = "sleep 300";
    let mut spec = env.spec("web", wait);
    spec.mounts = vec![Mount { source: volume.clone(), target: "/data".into(), read_only: false }];
    spec.extras.user = Some("1000:1000".into());
    let id = host.start(&spec).await.unwrap();
    assert_ne!(sh(&host, &id, "touch /data/mine").await.exit_code, 0, "nobody chose an owner");
    host.remove(&id).await.unwrap();

    // Files of root, a folder that only root may open, and a link out of the volume.
    let mut root = env.spec("root", wait);
    root.mounts = spec.mounts.clone();
    let id = host.start(&root).await.unwrap();
    let make = "mkdir -p /data/a/b && echo old > /data/a/b/file && chmod 700 /data/a \\
        && ln -s /etc/passwd /data/link && touch '/data/-x y' /data/.hidden";
    assert_eq!(sh(&host, &id, make).await.exit_code, 0);
    host.remove(&id).await.unwrap();

    let owner =
        |user, group| VolumeOwners(vec![VolumeOwner { volume: volume.clone(), user, group }]);
    spec.extras.owners = owner(1000, 1000);
    let id = host.start(&spec).await.unwrap();
    let write = "echo new >> /data/a/b/file && touch /data/mine && cat /data/a/b/file";
    assert_eq!(sh(&host, &id, write).await.out, b"old\nnew\n");
    let others = sh(&host, &id, "find /data ! -user 1000 -o ! -group 1000").await;
    assert_eq!((others.exit_code, others.out), (0, vec![]));
    host.remove(&id).await.unwrap();

    // Once the folder has its owner, a start leaves the files alone.
    let id = host.start(&root).await.unwrap();
    assert_eq!(sh(&host, &id, "chown 7 /data/mine").await.exit_code, 0);
    host.remove(&id).await.unwrap();
    let id = host.start(&spec).await.unwrap();
    assert_eq!(sh(&host, &id, "stat -c %u /data/mine").await.out, b"7\n");
    host.remove(&id).await.unwrap();
    spec.extras.owners = owner(1000, 1001);
    let id = host.start(&spec).await.unwrap();
    assert_eq!(sh(&host, &id, "stat -c %u:%g /data/mine").await.out, b"1000:1001\n");

    // No helper stays, and nobody gets the files of another app.
    assert!(!docker(&["ps", "-a", "--format", "{{.Names}}"]).contains("podnest-owner-vol"));
    spec.name = format!("{}-2", spec.name);
    spec.mounts.clear();
    assert_eq!(host.start(&spec).await.unwrap_err().code(), "invalid");
}

#[tokio::test]
async fn only_volumes_of_checks_are_listed_as_such() {
    let host = local();
    let env = Env::new(&host).await;
    let (plain, checked) = (new_id("vol"), new_id("vol"));
    for (name, volume, label) in [("db", &plain, None), ("check", &checked, Some(CHECK))] {
        let mut spec = env.spec(name, "sleep 300");
        spec.mounts =
            vec![Mount { source: volume.clone(), target: "/data".into(), read_only: false }];
        spec.labels.extend(label.map(|label| (label.to_owned(), "bak_1".to_owned())));
        host.start(&spec).await.unwrap();
    }
    let all = host.check_volumes().await.unwrap();
    assert_eq!(all[&checked].get(ENVIRONMENT), Some(&env.id));
    assert_eq!(all[&checked].get(CHECK).map(String::as_str), Some("bak_1"));
    assert!(!all.contains_key(&plain));
}

#[tokio::test]
async fn an_offline_container_reaches_nothing() {
    let host = local();
    let env = Env::new(&host).await;
    let web = host.start(&env.web("web")).await.unwrap();
    let id = host.start(&env.spec("near", "sleep 300")).await.unwrap();
    let ask = "wget -q -T 2 -O - http://web:8080";
    eventually("its neighbour answers", 10, async || sh(&host, &id, ask).await.exit_code == 0)
        .await;
    let address = inspect(&web, "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}");

    let spec = ContainerSpec { offline: true, aliases: vec![], ..env.spec("alone", "sleep 300") };
    let id = host.start(&spec).await.unwrap();
    for ask in [ask, &format!("wget -q -T 2 -O - http://{address}:8080")] {
        assert_ne!(sh(&host, &id, ask).await.exit_code, 0, "{ask}");
    }
    assert_eq!(sh(&host, &id, "ls /sys/class/net").await.out, b"lo\n");
    // Its network is not needed, and it is still found and removed like any other.
    assert!(host.list().await.unwrap().iter().any(|state| state.id == id));
}

#[tokio::test]
async fn a_volume_podnest_did_not_make_is_refused() {
    let host = local();
    let env = Env::new(&host).await;
    let volume = docker(&["volume", "create"]);
    let _volume = Foreign(&["volume", "rm"], volume.clone());
    let mut spec = env.spec("app", "sleep 300");
    spec.mounts = vec![Mount { source: volume, target: "/data".into(), read_only: false }];
    assert_eq!(host.start(&spec).await.unwrap_err().code(), "conflict");
}

#[tokio::test]
async fn a_volume_of_another_environment_is_refused() {
    let host = local();
    let (a, b) = (Env::new(&host).await, Env::new(&host).await);
    let volume = new_id("vol");
    let mount = Mount { source: volume, target: "/data".into(), read_only: false };
    let mut spec = a.spec("db", "sleep 300");
    spec.mounts = vec![mount.clone()];
    host.start(&spec).await.unwrap();

    let mut thief = b.spec("app", "sleep 300");
    thief.mounts = vec![mount];
    assert_eq!(host.start(&thief).await.unwrap_err().code(), "conflict");
    assert_eq!(host.state(&thief.name).await.unwrap(), None);
}

#[tokio::test]
async fn a_server_folder_needs_the_owners_permission() {
    let host = local();
    let env = Env::new(&host).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("film"), "hello").unwrap();
    let mut spec = env.spec("app", "sleep 300");
    let source = folder.path().to_str().unwrap().to_owned();
    spec.mounts = vec![Mount { source, target: "/data".into(), read_only: true }];
    let error = host.start(&spec).await.unwrap_err();
    assert!(matches!(&error, Error::Forbidden { permission } if permission == "servers.mount"));

    spec.server_folders = true;
    let id = host.start(&spec).await.unwrap();
    assert_eq!(sh(&host, &id, "cat /data/film").await.out, b"hello");
}

#[tokio::test]
async fn an_app_cannot_look_like_a_part_of_podnest() {
    let host = local();
    let env = Env::new(&host).await;
    let is_reserved =
        |name: &str| name.starts_with("com.docker.") || name.starts_with("dev.podnest.part");
    let mut spec = env.spec("app", "sleep 300");
    spec.labels = BTreeMap::from(
        ["com.docker.compose.project", "dev.podnest.part", "dev.podnest.service", "traefik.enable"]
            .map(|name| (name.to_owned(), "podnest".to_owned())),
    );
    let id = host.start(&spec).await.unwrap();
    let labels = host.state(&id).await.unwrap().unwrap().labels;
    assert!(!labels.keys().any(|name| is_reserved(name)), "{labels:?}");
    assert!(labels.contains_key("dev.podnest.service") && labels.contains_key("traefik.enable"));

    // Docker also copies the labels of the image, which the app's own Dockerfile can set.
    let image = |label: &str| {
        let tag = format!("{}:1", new_id("podnest-test"));
        let made = docker(&["create", IMAGE]);
        docker(&["commit", "-c", &format!("LABEL {label}=podnest"), &made, &tag]);
        docker(&["rm", &made]);
        Foreign(&["rmi", "-f"], tag)
    };
    for label in ["com.docker.compose.project", "dev.podnest.service"] {
        let image = image(label);
        let spec = ContainerSpec { image: image.1.clone(), ..env.spec("built", "sleep 300") };
        let id = host.start(&spec).await.unwrap();
        // The label stays, because Docker cannot leave it out, but it says nothing.
        assert_eq!(host.state(&id).await.unwrap().unwrap().labels[label], "");
        host.remove(&id).await.unwrap();
    }
    // The uninstaller looks only for the name of this one.
    let image = image("dev.podnest.part");
    let spec = ContainerSpec { image: image.1.clone(), ..env.spec("built", "sleep 300") };
    assert_eq!(host.start(&spec).await.unwrap_err().code(), "invalid");
}

#[tokio::test]
async fn a_failed_start_says_why_and_leaves_nothing() {
    let host = local();
    let env = Env::new(&host).await;

    let mut spec = env.spec("app", "");
    spec.command = Some(vec!["no-such-program".into()]);
    let error = host.start(&spec).await.unwrap_err();
    assert!(error.public_message().contains("no-such-program"), "{error}");
    assert_eq!(host.state(&spec.name).await.unwrap(), None);

    let spec =
        ContainerSpec { image: "podnest-no-such-image:1".into(), ..env.spec("app", "sleep 300") };
    let error = host.start(&spec).await.unwrap_err();
    assert_eq!(error.code(), "not_found", "{error}");
    assert!(error.public_message().contains("image"), "{error}");

    let spec = ContainerSpec { environment_id: "env_none".into(), ..env.spec("app", "sleep 300") };
    let error = host.start(&spec).await.unwrap_err();
    assert_eq!(error.code(), "not_found", "{error}");
    assert!(error.public_message().contains("network"), "{error}");
    assert_eq!(host.state(&spec.name).await.unwrap(), None);

    let spec = env.spec("app", "sleep 300");
    host.start(&spec).await.unwrap();
    assert_eq!(host.start(&spec).await.unwrap_err().code(), "conflict");
    assert!(host.state(&spec.name).await.unwrap().unwrap().running);
}

// ---- Logs, commands and images ----

#[tokio::test]
async fn logs_come_line_by_line() {
    let host = local();
    let env = Env::new(&host).await;
    // 40,000 letters in one line, which Docker saves in three parts.
    let script = "echo one; sleep 0.2; echo two >&2; sleep 0.2; \
                  head -c 40000 /dev/zero | tr '\\0' x; echo; printf end";
    let spec = env.spec("app", script);
    let id = host.start(&spec).await.unwrap();
    let all: Vec<LogLine> = host.logs(&id, 0, true).await.unwrap().try_collect().await.unwrap();

    let texts: Vec<&str> = all.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(texts, ["one", "two", &"x".repeat(40_000), "end"]);
    assert_eq!((all[0].stream, all[1].stream), (Stream::Out, Stream::Err));
    assert!(all.iter().all(|line| line.source == spec.name));
    assert!(all.is_sorted_by_key(|line| line.at_ms) && all[0].at_ms > 1_700_000_000_000);

    let later = host.logs(&id, all[1].at_ms, false).await.unwrap();
    let later: Vec<LogLine> = later.try_collect().await.unwrap();
    assert_eq!(later, all[1..]);

    for (count, wanted) in [(1000, &all[..]), (1, &all[3..])] {
        let last = host.last_logs(&id, count).await.unwrap();
        assert_eq!(last.try_collect::<Vec<LogLine>>().await.unwrap(), wanted);
    }
}

#[tokio::test]
async fn a_command_returns_its_output_and_code() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("app", "sleep 300")).await.unwrap();
    let out = sh(&host, &id, "printf 'a\\0b\\n\\nc'; printf oops >&2; exit 3").await;
    let expected = ExecOutput { exit_code: 3, out: b"a\0b\n\nc".to_vec(), err: b"oops".to_vec() };
    assert_eq!(out, expected);
    host.stop(&id, Duration::ZERO).await.unwrap();
    let error = host.exec(&id, &["true".into()]).await.unwrap_err();
    assert_eq!(error.code(), "conflict");
}

/// The app decides which program it is, so it may never stop writing.
#[tokio::test]
async fn a_command_that_writes_without_end_does_not_fill_the_memory() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("app", "sleep 300")).await.unwrap();
    let before = memory_mb();
    let yes = ["yes".to_owned(), "x".repeat(4000)];
    let answer = tokio::time::timeout(Duration::from_secs(20), host.exec(&id, &yes)).await;
    let grown = memory_mb().saturating_sub(before);
    assert!(grown < 200, "{grown} MB more");
    let error = answer.expect("it goes on").unwrap_err();
    assert!(error.public_message().contains("too much"), "{error}");
}

async fn pipe(host: &LocalHost, id: &str, script: &str, input: Option<BoxRead>) -> BoxRead {
    host.exec_stream(id, &["sh".into(), "-c".into(), script.into()], input).await.unwrap()
}

/// How much memory this test program uses now, in MB.
fn memory_mb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmRSS")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() / 1024
}

#[tokio::test]
async fn a_large_dump_and_restore_do_not_fill_the_memory() {
    const SIZE: u64 = 300 * 1024 * 1024;
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("db", "sleep 300")).await.unwrap();
    let before = memory_mb();

    let dump = pipe(&host, &id, &format!("head -c {SIZE} /dev/zero"), None).await;
    // The dump of one goes straight into the restore of another, so both run at once.
    let mut restore = pipe(&host, &id, "wc -c", Some(dump)).await;
    let mut out = String::new();
    restore.read_to_string(&mut out).await.unwrap();
    assert_eq!(out.trim(), SIZE.to_string());
    let used = memory_mb().saturating_sub(before);
    assert!(used < 100, "{used} MB");
}

#[tokio::test]
async fn streamed_bytes_arrive_unchanged_both_ways() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("db", "sleep 300")).await.unwrap();
    let bytes: Vec<u8> = (0..1_000_000u32).map(|n| (n * 7 % 251) as u8).collect();
    let input: BoxRead = Box::pin(std::io::Cursor::new(bytes.clone()));
    let mut out = Vec::new();
    // What it says on the other stream must not end up in the dump.
    pipe(&host, &id, "echo note >&2; cat", Some(input)).await.read_to_end(&mut out).await.unwrap();
    assert!(out == bytes, "{} bytes", out.len());
}

#[tokio::test]
async fn a_command_gets_its_secrets_in_the_environment() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("db", "sleep 300")).await.unwrap();
    let secret = "o'n\"e $1\ntwo";
    let script = r#"tr '\0' ' ' < /proc/$$/cmdline >&2; printf '%s' "$KEY"; cat"#;
    let command = ContainerCommand::new(["sh", "-c", script]).env("KEY", secret);
    assert!(!format!("{command:?}").contains("two"), "{command:?}");

    let answer = host.exec_with(&id, &command).await.unwrap();
    assert_eq!(answer.out, secret.as_bytes());
    let arguments = String::from_utf8(answer.err).unwrap();
    assert!(arguments.contains("$KEY") && !arguments.contains("two"), "{arguments}");

    let input: BoxRead = Box::pin(std::io::Cursor::new(b"three".to_vec()));
    let mut all = String::new();
    let mut read = host.exec_stream_with(&id, &command, Some(input)).await.unwrap();
    read.read_to_string(&mut all).await.unwrap();
    assert_eq!(all, format!("{secret}three"));
}

#[tokio::test]
async fn a_failed_dump_cannot_look_complete() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("db", "sleep 300")).await.unwrap();
    let mut out = Vec::new();
    let mut dump = pipe(&host, &id, "echo half; echo no such table >&2; exit 3", None).await;
    let error = dump.read_to_end(&mut out).await.unwrap_err().to_string();
    assert_eq!(out, b"half\n");
    assert!(error.contains("code 3") && error.contains("no such table"), "{error}");

    // The command ended without reading its input, which never ends.
    let endless: BoxRead = Box::pin(tokio::io::repeat(b'x'));
    let error = pipe(&host, &id, "exit 4", Some(endless)).await.read_to_end(&mut out).await;
    assert!(error.unwrap_err().to_string().contains("code 4"));

    // A backup that breaks off while it is read. The command itself is content with half of it.
    let broken = tokio_util::io::StreamReader::new(futures_util::stream::iter([
        Ok(&b"half"[..]),
        Err(std::io::Error::other("the connection broke")),
    ]));
    let mut restore = pipe(&host, &id, "cat > /dev/null", Some(Box::pin(broken))).await;
    let error = restore.read_to_end(&mut out).await.unwrap_err().to_string();
    assert!(error.contains("the connection broke"), "{error}");

    host.stop(&id, Duration::ZERO).await.unwrap();
    let Err(error) = host.exec_stream(&id, &["true".into()], None).await else { panic!() };
    assert_eq!(error.code(), "conflict");
}

#[tokio::test]
async fn an_image_can_be_loaded_started_and_removed() {
    let host = local();
    let env = Env::new(&host).await;
    let folder = tempfile::tempdir().unwrap();
    let tag = format!("{}:1", new_id("podnest-test"));
    let _tag = Foreign(&["rmi", "-f"], tag.clone());
    // An image of its own, so that removing it does not touch the one the other tests use.
    let made = docker(&["create", IMAGE]);
    let _made = Foreign(&["rm", "-f"], made.clone());
    docker(&["commit", "-m", &tag, &made, &tag]);
    let file = folder.path().join("image.tar");
    docker(&["save", "-o", file.to_str().unwrap(), &tag]);
    docker(&["rmi", &tag]);

    let tar: BoxRead = Box::pin(tokio::fs::File::open(&file).await.unwrap());
    let image = host.load_image(tar).await.unwrap();
    assert!(image.starts_with("sha256:"), "{image}");
    let spec = ContainerSpec { image: image.clone(), ..env.spec("app", "sleep 300") };
    let id = host.start(&spec).await.unwrap();
    assert_eq!(host.remove_image(&image).await.unwrap_err().code(), "conflict");
    host.remove(&id).await.unwrap();
    host.remove_image(&image).await.unwrap();
    host.remove_image(&image).await.unwrap();
    assert_eq!(host.start(&spec).await.unwrap_err().code(), "not_found");

    let broken: BoxRead = Box::pin(&b"this is not an image"[..]);
    host.load_image(broken).await.unwrap_err();
}

/// Docker behind a connection that breaks off after `limit` bytes of an answer.
fn breaking_docker(folder: &Path, limit: u64) -> LocalHost {
    let socket = folder.join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut docker = UnixStream::connect(DOCKER).await.unwrap();
                let (from_client, mut to_client) = client.split();
                let (from_docker, mut to_docker) = docker.split();
                let (mut asked, mut answer) = (from_client, from_docker.take(limit));
                tokio::select! {
                    _ = tokio::io::copy(&mut asked, &mut to_docker) => {}
                    _ = tokio::io::copy(&mut answer, &mut to_client) => {}
                }
            });
        }
    });
    LocalHost::new(socket, &config(Path::new("/srv/podnest-test")))
}

#[tokio::test]
async fn output_whose_connection_broke_cannot_look_complete() {
    let host = local();
    let env = Env::new(&host).await;
    let id = host.start(&env.spec("db", "sleep 300")).await.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let breaking = breaking_docker(folder.path(), 300_000);
    let command = "head -c 1000000 /dev/zero";
    let mut dump = pipe(&breaking, &id, command, None).await;
    // The command itself ends well meanwhile, because Docker goes on reading its output.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut out = Vec::new();
    let error = dump.read_to_end(&mut out).await.unwrap_err().to_string();
    assert!(out.len() < 1_000_000 && error.contains("broke off"), "{error}");

    let command = ["sh", "-c", command].map(str::to_owned);
    let error = format!("{:?}", breaking.exec(&id, &command).await.unwrap_err());
    assert!(error.contains("broke off"), "{error}");
}

#[tokio::test]
async fn an_image_is_downloaded_once() {
    let host = local();
    // No other test uses this one.
    let image = "hello-world:linux";
    try_docker(&["rmi", "-f", image]).ok();
    host.pull_image(image).await.unwrap();
    let id = inspect(image, "{{.Id}}");
    host.pull_image(image).await.unwrap();
    assert_eq!(inspect(image, "{{.Id}}"), id);
    host.remove_image(image).await.unwrap();

    for missing in ["hello-world:no-such-tag", "podnest-no-such-image", "Not An Image", ""] {
        let error = host.pull_image(missing).await.unwrap_err();
        let message = error.public_message();
        assert!(error.code() == "invalid" && message.contains(missing), "{error}");
        assert!(!message.contains("manifest"), "{message}");
    }
}

/// Whoever owns these names at Docker Hub could otherwise replace the image of an app, and any team
/// could start the app of another one.
#[tokio::test]
async fn images_of_apps_are_never_given_out() {
    let host = local();
    let app = format!("podnest-app/{}:dep_1", new_id("svc"));
    docker(&["tag", IMAGE, &app]);
    let id = inspect(&app, "{{.Id}}");
    let short = &id.trim_start_matches("sha256:")[..12];
    let results = [
        host.pull_image(&app).await,
        host.pull_image(&format!("docker.io/{app}")).await,
        host.pull_image(&format!("index.docker.io/{app}")).await,
        host.pull_image(&id).await,
        host.pull_image(short).await,
        host.take_image(&id, None, "podnest-app/svc_1:dep_1").await.map(drop),
    ];
    docker(&["rmi", &app]);
    for (at, result) in results.into_iter().enumerate() {
        let message = result.expect_err(&at.to_string()).public_message();
        assert_eq!(message.contains("used by Podnest"), at < 3, "{at}: {message}");
    }
}

#[tokio::test]
async fn taking_an_image_leaves_no_second_name() {
    let host = local();
    // No other test uses this one.
    let image = "hello-world:latest";
    try_docker(&["rmi", "-f", image]).ok();
    let own = format!("podnest-app/{}:dep_1", new_id("svc"));
    host.take_image(image, None, &own).await.unwrap();
    assert!(try_docker(&["image", "inspect", image]).is_err(), "it would stay for ever");
    inspect(&own, "{{.Id}}");

    // One that was there before belongs to somebody else.
    docker(&["tag", &own, image]);
    host.take_image(image, None, &own).await.unwrap();
    inspect(image, "{{.Id}}");
    docker(&["rmi", &own, image]);
}

/// Docker where other apps, one after another, just removed the image that gets a second name.
fn docker_with_others(folder: &Path, others: usize) -> LocalHost {
    let socket = folder.join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let left = Arc::new(AtomicUsize::new(others));
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let left = left.clone();
            tokio::spawn(async move {
                let mut docker = UnixStream::connect(DOCKER).await.unwrap();
                let (mut asked, mut answer) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
                loop {
                    let sent = tokio::select! {
                        Ok(read @ 1..) = client.read(&mut asked) => {
                            let text = String::from_utf8_lossy(&asked[..read]);
                            let line = text.lines().next().unwrap_or_default();
                            let is_tag = line.starts_with("POST") && line.contains("/tag?");
                            if is_tag && left.load(Ordering::SeqCst) > 0 {
                                left.fetch_sub(1, Ordering::SeqCst);
                                let no = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n";
                                client.write_all(no.as_bytes()).await
                            } else {
                                docker.write_all(&asked[..read]).await
                            }
                        }
                        Ok(read @ 1..) = docker.read(&mut answer) => {
                            client.write_all(&answer[..read]).await
                        }
                        else => return,
                    };
                    if sent.is_err() {
                        return;
                    }
                }
            });
        }
    });
    LocalHost::new(socket, &config(Path::new("/srv/podnest-test")))
}

#[tokio::test]
async fn many_can_take_the_same_image_at_the_same_moment() {
    let folder = tempfile::tempdir().unwrap();
    let host = docker_with_others(folder.path(), 7);
    let own = format!("podnest-app/{}:dep_1", new_id("svc"));
    let taken = host.take_image(IMAGE, None, &own).await;
    let there = try_docker(&["rmi", &own]);
    taken.unwrap();
    there.unwrap();
}

#[tokio::test]
async fn a_port_can_be_opened_to_the_outside() {
    let host = local();
    let env = Env::new(&host).await;
    // A port that is free now.
    let server = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
    let mut spec = env.web("db");
    spec.ports = vec![Port { container: 8080, server, ..Port::default() }];
    let id = host.start(&spec).await.unwrap();
    let bindings = inspect(&id, "{{json .HostConfig.PortBindings}}");
    assert!(bindings.contains(&server.to_string()), "{bindings}");
    eventually("it answers from outside", 10, async || {
        let url = format!("http://127.0.0.1:{server}/");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        match client.get(url).send().await {
            Ok(answer) => answer.text().await.unwrap() == "hello\n",
            Err(_) => false,
        }
    })
    .await;

    // Taken by another container, and by another program.
    let listener = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    for taken in [server, listener.local_addr().unwrap().port()] {
        let mut second = env.web("second");
        second.ports = vec![Port { container: 8080, server: taken, ..Port::default() }];
        let error = host.start(&second).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        assert!(error.public_message().contains(&format!("port {taken} ")), "{error}");
        assert_eq!(host.state(&second.name).await.unwrap(), None);
    }
    // Caddy's own, even while Caddy is stopped.
    for port in [0, 80, 443] {
        let mut second = env.web("second");
        second.ports = vec![Port { container: 8080, server: port, ..Port::default() }];
        assert_eq!(host.start(&second).await.unwrap_err().code(), "invalid", "{port}");
    }
}

/// Another container asks the server at its address in Docker's network, so it is a stranger there.
fn from_outside(port: u16) -> Result<String, String> {
    let gateway = "ip route | awk '/default/ { print $3 }'";
    let ask = format!("wget -qO- -T 3 http://$({gateway}):{port}/");
    try_docker(&["run", "--rm", "busybox:1.37", "sh", "-c", &ask])
}

#[tokio::test]
async fn a_port_can_be_open_only_on_the_server() {
    let host = local();
    let env = Env::new(&host).await;
    let server = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
    let port = Port { container: 8080, server, ..Port::default() };
    let mut spec = env.web("db");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for local_only in [false, true] {
        spec.ports = vec![Port { local_only, ..port }];
        host.remove(&spec.name).await.unwrap();
        host.start(&spec).await.unwrap();
        eventually("the server itself reaches it", 10, async || {
            client.get(format!("http://127.0.0.1:{server}/")).send().await.is_ok()
        })
        .await;
        assert_eq!(from_outside(server).is_ok(), !local_only, "{local_only}");
    }

    // Another program has it, only there or everywhere.
    for address in ["127.0.0.1:0", "0.0.0.0:0"] {
        let listener = std::net::TcpListener::bind(address).unwrap();
        let taken = listener.local_addr().unwrap().port();
        let mut second = env.web("second");
        second.ports = vec![Port { server: taken, local_only: true, ..port }];
        let error = host.start(&second).await.unwrap_err().public_message();
        assert!(error.contains(&format!("port {taken} ")), "{error}");
    }
}

#[tokio::test]
async fn the_volumes_of_one_environment_are_listed() {
    let host = local();
    let (env, other) = (Env::new(&host).await, Env::new(&host).await);
    let mut volumes = Vec::new();
    for env in [&env, &other] {
        let volume = new_id("vol");
        let mut spec = env.spec("app", "sleep 300");
        let mount = Mount { source: volume.clone(), target: "/data".into(), read_only: false };
        spec.mounts = vec![mount];
        host.start(&spec).await.unwrap();
        volumes.push(volume);
    }
    // The label of the environment alone does not make it Podnest's.
    let label = format!("{ENVIRONMENT}={}", env.id);
    let foreign = docker(&["volume", "create", "--label", &label]);
    let _foreign = Foreign(&["volume", "rm"], foreign);
    assert_eq!(host.volumes(&env.id).await.unwrap(), [volumes[0].clone()]);
    assert!(host.volumes("").await.unwrap().is_empty());
}

#[tokio::test]
async fn the_images_with_one_name_are_listed() {
    let host = local();
    let name = new_id("podnest-test/app");
    let tags = [format!("{name}:1"), format!("{name}:2")];
    let others = [format!("{name}x:1"), new_id("podnest-test-other")];
    let _tags: Vec<_> = tags
        .iter()
        .chain(&others)
        .map(|tag| {
            docker(&["tag", IMAGE, tag]);
            Foreign(&["rmi"], tag.clone())
        })
        .collect();
    let mut found = host.images(&name).await.unwrap();
    found.sort();
    assert_eq!(found, tags);
    assert!(host.images("").await.unwrap().is_empty());
    assert!(host.images(&new_id("podnest-test/none")).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_network_is_removed_when_only_caddy_is_left_in_it() {
    let host = local();
    let (env, other) = (Env::new(&host).await, Env::new(&host).await);
    let caddy = new_id("podnest-test-caddy");
    docker(&["run", "-d", "--name", &caddy, IMAGE, "sleep", "300"]);
    let _caddy = Foreign(&["rm", "-f"], caddy.clone());
    for env in [&env, &other] {
        docker(&["network", "connect", &network_name(&env.id), &caddy]);
    }
    let networks = |id: &str| inspect(id, "{{json .NetworkSettings.Networks}}");
    let refused = async || {
        let error = host.remove_network(&env.id, &caddy).await.unwrap_err();
        assert_eq!(error.code(), "conflict", "{error}");
        assert!(networks(&caddy).contains(&network_name(&env.id)));
    };

    let app = host.start(&env.spec("app", "sleep 300")).await.unwrap();
    refused().await;
    host.stop(&app, Duration::ZERO).await.unwrap();
    refused().await;
    host.remove(&app).await.unwrap();

    // Something the owner of the server connected by hand, even while it is stopped.
    let own = docker(&["run", "-d", "--network", &network_name(&env.id), IMAGE, "sleep", "300"]);
    let foreign = Foreign(&["rm", "-f"], own.clone());
    refused().await;
    assert!(networks(&own).contains(&network_name(&env.id)));
    docker(&["kill", &own]);
    refused().await;
    drop(foreign);

    host.remove_network(&env.id, &caddy).await.unwrap();
    host.remove_network(&env.id, &caddy).await.unwrap();
    assert!(try_docker(&["network", "inspect", &network_name(&env.id)]).is_err());
    // Caddy still runs, and still reaches the other one.
    assert_eq!(inspect(&caddy, "{{.State.Running}}"), "true");
    assert!(networks(&caddy).contains(&network_name(&other.id)));

    // A stopped Caddy could not start again if its network were just gone.
    docker(&["kill", &caddy]);
    host.remove_network(&other.id, &caddy).await.unwrap();
    docker(&["start", &caddy]);

    let id = new_id("env");
    docker(&["network", "create", &network_name(&id)]);
    let _foreign = Foreign(&["network", "rm"], network_name(&id));
    host.remove_network(&id, &caddy).await.unwrap();
    docker(&["network", "inspect", &network_name(&id)]);
}

#[tokio::test]
async fn only_podnests_unused_volumes_are_removed() {
    let host = local();
    let env = Env::new(&host).await;
    let volume = new_id("vol");
    let mut spec = env.spec("db", "sleep 300");
    spec.mounts = vec![Mount { source: volume.clone(), target: "/data".into(), read_only: false }];
    let id = host.start(&spec).await.unwrap();
    assert_eq!(host.remove_volume(&volume).await.unwrap_err().code(), "conflict");
    host.remove(&id).await.unwrap();
    host.remove_volume(&volume).await.unwrap();
    assert!(try_docker(&["volume", "inspect", &volume]).is_err());
    host.remove_volume(&volume).await.unwrap();
    host.remove_volume("").await.unwrap();

    let foreign = docker(&["volume", "create"]);
    let _foreign = Foreign(&["volume", "rm"], foreign.clone());
    host.remove_volume(&foreign).await.unwrap();
    docker(&["volume", "inspect", &foreign]);
}

#[tokio::test]
async fn usage_grows_with_the_work() {
    let host = local();
    let env = Env::new(&host).await;
    let busy = host.start(&env.spec("busy", "while true; do :; done")).await.unwrap();
    let web_spec = env.web("web");
    let web = host.start(&web_spec).await.unwrap();
    // Holds about 20 MB in a variable, and reads a file that Linux then keeps in its cache.
    let script = "x=$(head -c 20000000 /dev/zero | tr '\\0' x); head -c 30000000 /dev/zero > /f; \
                  cat /f > /dev/null; echo ready; sleep 300 & wait";
    let mut spec = env.spec("large", script);
    spec.memory_mb = 256;
    let large = host.start(&spec).await.unwrap();
    let asleep = host.start(&env.spec("asleep", "true")).await.unwrap();
    stopped(&host, &asleep).await;
    host.logs(&large, 0, true).await.unwrap().next().await.unwrap().unwrap();

    let read = async || -> BTreeMap<String, ContainerUsage> {
        host.usage().await.unwrap().into_iter().map(|usage| (usage.id.clone(), usage)).collect()
    };
    let (first, server) = (read().await, host.server_usage().await.unwrap());
    let start = Instant::now();
    eventually("web answers", 10, async || fetch(&host, &web, "web:8080").await.is_ok()).await;
    fetch(&host, &large, "web:8080").await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (second, later) = (read().await, host.server_usage().await.unwrap());

    assert!(!second.contains_key(&asleep));
    assert_eq!(second[&web].name, web_spec.name);
    assert_eq!(second[&web].labels[ENVIRONMENT], env.id);
    let work = second[&busy].cpu_total_ns - first[&busy].cpu_total_ns;
    assert!(work > 100_000_000 && work < 2 * start.elapsed().as_nanos() as u64, "{work}");
    assert!(second[&web].net_in > first[&web].net_in);
    assert!(second[&web].net_out > first[&web].net_out);
    let memory = second[&large].memory_bytes / 1_000_000;
    assert!((20..48).contains(&memory), "{memory} MB");

    assert!(later.cpu_busy_ns - server.cpu_busy_ns >= work / 2);
    assert!(later.cpu_idle_ns >= server.cpu_idle_ns);
    assert!(later.memory_used_bytes > 0 && later.memory_used_bytes < later.memory_total_bytes);
}

// ---- The engine program ----

struct Engine {
    socket: PathBuf,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<Result<()>>,
}

impl Engine {
    async fn start(folder: &Path, host: Arc<dyn Host>, look: Look) -> Self {
        let (config, stop) = (config(folder), CancellationToken::new());
        let socket = config.engine_socket.clone();
        let token = stop.clone();
        let task = tokio::spawn(async move {
            start::run(&config, host.clone(), Arc::new(OneServer(host)), look, token).await
        });
        eventually("the socket opens", 5, async || UnixStream::connect(&socket).await.is_ok())
            .await;
        Self { socket, stop, task }
    }

    /// Status and body.
    async fn ask(&self, method: &str, path: &str) -> (u16, String) {
        let mut stream = UnixStream::connect(&self.socket).await.unwrap();
        let request = format!("{method} {path} HTTP/1.0\r\nHost: engine\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_owned())
    }

    async fn health(&self) -> (u16, String) {
        let (code, body) = self.ask("GET", "/health").await;
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        (code, body["status"].as_str().unwrap().to_owned())
    }

    async fn becomes(&self, code: u16, status: &str) {
        eventually(status, 10, async || self.health().await == (code, status.into())).await;
    }

    async fn stop(self) {
        self.stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), self.task).await.unwrap().unwrap().unwrap();
        assert!(!self.socket.exists());
    }
}

struct OneServer(Arc<dyn Host>);

#[async_trait]
impl Hosts for OneServer {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        if server_id == "srv_a" { Ok(self.0.clone()) } else { Err(Error::not_found("server")) }
    }
}

fn no_jobs() -> Look {
    Arc::new(|_| Box::pin(async { Ok(()) }))
}

/// Counts how often the engine looks for jobs. The first look fails, which must not end the loop.
fn counted() -> (Look, Arc<AtomicUsize>) {
    let looks = Arc::new(AtomicUsize::new(0));
    let count = looks.clone();
    let look: Look = Arc::new(move |_| {
        let first = count.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move { if first { Err(Error::TooMany) } else { Ok(()) } })
    });
    (look, looks)
}

#[tokio::test]
async fn engine_waits_for_docker() {
    let folder = tempfile::tempdir().unwrap();
    let docker = folder.path().join("docker.sock");
    let host = Arc::new(LocalHost::new(docker.clone(), &config(folder.path())));
    let engine = Engine::start(folder.path(), host, no_jobs()).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(engine.health().await, (503, "docker_unreachable".into()));

    std::os::unix::fs::symlink(DOCKER, &docker).unwrap();
    engine.becomes(200, "ok").await;

    std::fs::remove_file(&docker).unwrap();
    assert_eq!(engine.health().await, (503, "docker_unreachable".into()));
    engine.stop().await;
}

/// The real Docker on a server whose disk is almost full.
struct FullDisk(LocalHost);

#[async_trait]
impl Host for FullDisk {
    async fn ensure_network(&self, environment_id: &str, subnet: &str) -> Result<()> {
        self.0.ensure_network(environment_id, subnet).await
    }
    async fn start(&self, spec: &ContainerSpec) -> Result<String> {
        self.0.start(spec).await
    }
    async fn stop(&self, id: &str, grace: Duration) -> Result<()> {
        self.0.stop(id, grace).await
    }
    async fn remove(&self, id: &str) -> Result<()> {
        self.0.remove(id).await
    }
    async fn state(&self, id: &str) -> Result<Option<ContainerState>> {
        self.0.state(id).await
    }
    async fn list(&self) -> Result<Vec<ContainerState>> {
        self.0.list().await
    }
    async fn logs(
        &self,
        id: &str,
        since_ms: i64,
        follow: bool,
    ) -> Result<BoxStream<'static, Result<LogLine>>> {
        self.0.logs(id, since_ms, follow).await
    }
    async fn exec(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        self.0.exec(id, command).await
    }
    async fn exec_stream(
        &self,
        id: &str,
        command: &[String],
        input: Option<BoxRead>,
    ) -> Result<BoxRead> {
        self.0.exec_stream(id, command, input).await
    }
    async fn load_image(&self, tar: BoxRead) -> Result<String> {
        self.0.load_image(tar).await
    }
    async fn pull_image(&self, image: &str) -> Result<()> {
        self.0.pull_image(image).await
    }
    async fn remove_image(&self, image: &str) -> Result<()> {
        self.0.remove_image(image).await
    }
    async fn take_image(
        &self,
        image: &str,
        login: Option<&Login>,
        name: &str,
    ) -> Result<Option<u16>> {
        self.0.take_image(image, login, name).await
    }
    async fn image_id(&self, name: &str) -> Result<Option<String>> {
        self.0.image_id(name).await
    }
    async fn remove_volume(&self, name: &str) -> Result<()> {
        self.0.remove_volume(name).await
    }
    async fn usage(&self) -> Result<Vec<ContainerUsage>> {
        self.0.usage().await
    }
    async fn server_usage(&self) -> Result<ServerUsage> {
        self.0.server_usage().await
    }
    async fn disk(&self) -> Result<DiskSpace> {
        Ok(DiskSpace { free_bytes: 1 << 30, ..self.0.disk().await? })
    }
}

/// Podnest's own container cannot see Docker's folder. It asks for the disk of its own root instead.
#[tokio::test]
async fn a_container_sees_how_full_the_disk_of_docker_is() {
    let outside = local().image_disk().await.unwrap();
    let inside = docker(&["run", "--rm", "--read-only", "busybox:1.37", "df", "-Pk", "/"]);
    let words: Vec<&str> = inside.lines().last().unwrap().split_whitespace().collect();
    assert_eq!(words[1].parse::<u64>().unwrap() * 1024, outside.total_bytes, "{inside}");
}

#[tokio::test]
async fn engine_survives_a_full_disk() {
    let folder = tempfile::tempdir().unwrap();
    let real = local().disk().await.unwrap();
    assert!(real.total_bytes > real.free_bytes && real.free_bytes > 0, "{real:?}");

    let host = Arc::new(FullDisk(local()));
    let refusal = host.disk().await.unwrap().check_room_for_build().unwrap_err();
    assert!(refusal.public_message().contains("1.0 GB is free"), "{refusal}");
    let engine = Engine::start(folder.path(), host, no_jobs()).await;
    // Still 200: it runs, switches and rolls back apps. Only builds wait.
    engine.becomes(200, "disk_full").await;
    engine.stop().await;
}

#[tokio::test]
async fn engine_waits_for_its_database() {
    let folder = tempfile::tempdir().unwrap();
    // A file where the data folder should be, so the database cannot open.
    std::fs::write(folder.path().join("data"), "").unwrap();
    let (look, looks) = counted();
    let engine = Engine::start(folder.path(), Arc::new(local()), look).await;
    assert_eq!(engine.health().await, (503, "database_unreachable".into()));
    assert_eq!(looks.load(Ordering::SeqCst), 0);

    std::fs::remove_file(folder.path().join("data")).unwrap();
    engine.becomes(200, "ok").await;
    eventually("it looks for jobs", 5, async || looks.load(Ordering::SeqCst) > 0).await;
    engine.stop().await;
}

#[tokio::test]
async fn engine_looks_for_jobs_when_told_and_by_itself() {
    let folder = tempfile::tempdir().unwrap();
    let (look, looks) = counted();
    let engine = Engine::start(folder.path(), Arc::new(local()), look).await;
    eventually("the first look", 5, async || looks.load(Ordering::SeqCst) >= 1).await;
    assert_eq!(engine.ask("POST", "/wake").await.0, 204);
    eventually("a look right after", 1, async || looks.load(Ordering::SeqCst) >= 2).await;
    eventually("a look by itself", 5, async || looks.load(Ordering::SeqCst) >= 3).await;
    engine.stop().await;
}

#[tokio::test]
async fn engine_puts_interrupted_jobs_back() {
    let folder = tempfile::tempdir().unwrap();
    let db = Db::connect(&config(folder.path()).database_url).await.unwrap();
    let tx = db.begin_write().await.unwrap();
    let server =
        "INSERT INTO servers (id, name, kind, status) VALUES ('srv_1', 'x', 'local', 'ok')";
    tx.execute_unprepared(server).await.unwrap();
    let job = NewJob {
        kind: JobKind::Deploy,
        payload: serde_json::json!({}),
        server_id: "srv_1".into(),
        group_key: None,
        run_at_ms: 0,
    };
    let id = queue::enqueue(&tx, job).await.unwrap();
    tx.commit().await.unwrap();
    // A worker that took the job long ago and was then killed.
    let long_ago = TestClock::new(1_000);
    let claimed = queue::claim(&db, &long_ago, "old", "srv_1", JobKind::Deploy, 1).await.unwrap();
    assert_eq!(claimed.unwrap().id, id);

    let engine = Engine::start(folder.path(), Arc::new(local()), no_jobs()).await;
    eventually("the job waits again", 5, async || {
        let job = jobs::Entity::find_by_id(&id).one(db.read()).await.unwrap().unwrap();
        job.state == JobState::Waiting
    })
    .await;
    engine.stop().await;
}

#[tokio::test]
async fn engine_streams_logs_of_apps_only() {
    let folder = tempfile::tempdir().unwrap();
    let host = Arc::new(local());
    let env = Env::new(&host).await;
    let engine = Engine::start(folder.path(), host.clone(), no_jobs()).await;
    let id = host.start(&env.spec("app", "echo one; echo two; sleep 300")).await.unwrap();
    let path = format!("/servers/srv_a/containers/{id}/logs");
    eventually("both lines", 10, async || engine.ask("GET", &path).await.1.lines().count() == 2)
        .await;
    let (code, body) = engine.ask("GET", &path).await;
    let lines: Vec<LogLine> = body.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((code, lines[0].text.as_str(), lines[1].text.as_str()), (200, "one", "two"));

    let foreign = docker(&["run", "-d", IMAGE, "sh", "-c", "echo private; sleep 300"]);
    let _foreign = Foreign(&["rm", "-f"], foreign.clone());
    let (code, body) =
        engine.ask("GET", &format!("/servers/srv_a/containers/{foreign}/logs")).await;
    assert!(code == 404 && !body.contains("private"), "{code} {body}");

    // A person chooses the name of a database, and another container can have it already.
    let mut spec = env.spec("db", "echo rows; sleep 300");
    spec.labels.insert("dev.podnest.service".into(), "svc_a".into());
    let database = host.start(&spec).await.unwrap();
    for (name, service, code) in [
        (&*database, "svc_a", 200),
        (&*spec.name, "svc_a", 200),
        (&*spec.name, "svc_b", 404),
        (&*id, "svc_a", 404),
    ] {
        let path = format!("/servers/srv_a/containers/{name}/logs?last=10&service_id={service}");
        let (said, body) = engine.ask("GET", &path).await;
        assert_eq!(said, code, "{name} of {service}: {body}");
        assert!(code == 200 || !body.contains("rows"), "{body}");
    }

    // Somebody still following a log does not keep the engine from stopping.
    let mut open = UnixStream::connect(&engine.socket).await.unwrap();
    let request = format!("GET {path}?follow=true HTTP/1.1\r\nHost: engine\r\n\r\n");
    open.write_all(request.as_bytes()).await.unwrap();
    open.read_u8().await.unwrap();
    engine.stop().await;
}

#[tokio::test]
async fn a_second_engine_does_not_take_over() {
    let folder = tempfile::tempdir().unwrap();
    let engine = Engine::start(folder.path(), Arc::new(local()), no_jobs()).await;
    let config = config(folder.path());
    let second = {
        let host = Arc::new(local());
        let servers = Arc::new(OneServer(host.clone()));
        start::run(&config, host, servers, no_jobs(), CancellationToken::new()).await
    };
    assert!(second.unwrap_err().to_string().contains("already"));
    assert_eq!(engine.ask("POST", "/wake").await.0, 204);
    engine.stop().await;

    // A socket left behind by a crash is no obstacle.
    drop(std::os::unix::net::UnixListener::bind(&config.engine_socket).unwrap());
    assert!(config.engine_socket.exists());
    let engine = Engine::start(folder.path(), Arc::new(local()), no_jobs()).await;
    engine.stop().await;
}

#[tokio::test]
async fn two_projects_can_use_the_same_names() {
    let host = local();
    let env = Env::new(&host).await;
    let page = |name: &str, text: &str| {
        let script = format!("mkdir /www; echo {text} > /www/index.html; httpd -f -p 80 -h /www");
        env.spec(name, &script)
    };
    let (one, two) = (page("one", "one"), page("two", "two"));
    // Another container calls itself "db" for everybody.
    let loud = ContainerSpec { aliases: vec!["db".into()], ..page("loud", "loud") };
    host.start(&loud).await.unwrap();
    let asks = |name: &str, db: &ContainerSpec| {
        let mut spec = env.spec(name, "sleep 300");
        spec.extras.links = vec![(db.name.clone(), "db".into())];
        spec
    };
    // They start before the containers they name.
    let first = host.start(&asks("first", &one)).await.unwrap();
    let second = host.start(&asks("second", &two)).await.unwrap();
    host.start(&one).await.unwrap();
    host.start(&two).await.unwrap();
    for (id, wanted) in [(&first, "one"), (&second, "two")] {
        eventually(wanted, 5, async || fetch(&host, id, "db").await.as_deref() == Ok(wanted)).await;
    }
    // One that was made again has another address, and is still found.
    host.remove(&one.name).await.unwrap();
    host.start(&page("filler", "x")).await.unwrap();
    host.start(&one).await.unwrap();
    eventually("again", 5, async || fetch(&host, &first, "db").await.as_deref() == Ok("one")).await;
}

#[tokio::test]
async fn extras_reach_the_container() {
    let host = local();
    let env = Env::new(&host).await;
    let volume = format!("vol-{}", env.id);
    let mut fill = env.spec("fill", "mkdir /p/conf; echo hello > /p/conf/a; sleep 300");
    fill.mounts = vec![Mount { source: volume.clone(), target: "/p".into(), read_only: false }];
    let id = host.start(&fill).await.unwrap();
    eventually("filled", 5, async || sh(&host, &id, "cat /p/conf/a").await.exit_code == 0).await;

    let mut spec = env.spec("app", "trap 'exit 0' INT; touch /mem/ok; sleep 300 & wait");
    let part = |path: &str, target: &str| VolumePart {
        volume: volume.clone(),
        path: path.into(),
        target: target.into(),
        read_only: true,
    };
    spec.extras = Extras {
        parts: vec![part("conf/a", "/etc/a.conf"), part("conf", "/conf")],
        health: Some(HealthTest {
            test: vec!["CMD-SHELL".into(), "test -e /mem/ok".into()],
            interval_ms: 1000,
            timeout_ms: 1000,
            start_ms: 0,
            retries: 2,
        }),
        tmpfs: BTreeMap::from([("/mem".into(), "size=1m".into())]),
        user: Some("0:0".into()),
        working_dir: Some("/conf".into()),
        hostname: Some("shop".into()),
        shm_bytes: Some(8 * 1024 * 1024),
        ulimits: vec![("nofile".into(), 1000, 2000)],
        sysctls: BTreeMap::from([("net.core.somaxconn".into(), "77".into())]),
        hosts: vec!["other:10.9.8.7".into()],
        drop_rights: vec!["ALL".into()],
        keep_rights: vec!["CHOWN".into()],
        init: true,
        read_only: true,
        stop_signal: Some("SIGINT".into()),
        ..Default::default()
    };
    let id = host.start(&spec).await.unwrap();
    let script = "cat /etc/a.conf a; hostname; ulimit -n; cat /proc/sys/net/core/somaxconn; \
                  grep -c 10.9.8.7 /etc/hosts; grep CapEff /proc/self/status; touch /x || echo no";
    let out = String::from_utf8(sh(&host, &id, script).await.out).unwrap();
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(lines[..6], ["hello", "hello", "shop", "1000", "77", "1"]);
    assert!(lines[6].ends_with("0000000000000001") && lines[7] == "no", "{out}");
    let health = async || host.state(&id).await.unwrap().unwrap().health;
    eventually("healthy", 10, async || health().await == Some(Health::Healthy)).await;
    sh(&host, &id, "rm /mem/ok").await;
    eventually("unhealthy", 15, async || health().await == Some(Health::Unhealthy)).await;

    // A file that is not there must not become an empty folder.
    let mut wrong = env.spec("wrong", "sleep 300");
    wrong.extras.parts = vec![part("missing", "/x")];
    assert!(host.start(&wrong).await.is_err());
}

#[tokio::test]
async fn the_space_of_an_app_is_what_its_containers_and_volumes_hold() {
    const MB: u64 = 1024 * 1024;
    let host = local();
    let env = Env::new(&host).await;
    let (service, volume, other) = (new_id("svc"), new_id("vol"), new_id("vol"));
    let fill = "head -c 5242880 /dev/urandom > /own; head -c 9437184 /dev/urandom > /data/a; \
                mkdir -m 700 /data/closed; echo x > /data/closed/b; chown -R 1234 /data/closed; \
                touch /data/ready; exec sleep 600";
    let mut spec = env.spec("writer", fill);
    spec.labels.insert("dev.podnest.service".into(), service.clone());
    let to_data = |source: &String| Mount {
        source: source.clone(),
        target: "/data".into(),
        read_only: false,
    };
    spec.mounts = vec![to_data(&volume)];
    let id = host.start(&spec).await.unwrap();
    // Another app of the environment does not count.
    let mut neighbor = env.spec("neighbor", fill);
    neighbor.mounts = vec![to_data(&other)];
    host.start(&neighbor).await.unwrap();
    let start = Instant::now();
    while sh(&host, &id, "test -e /data/ready").await.exit_code != 0 {
        assert!(start.elapsed() < Duration::from_secs(30));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let missing = new_id("vol");
    let volumes = [volume.clone(), missing.clone()];
    let of = SpaceOf { service_id: &service, environment_id: &env.id, volumes: &volumes };
    // Also while it is stopped, because its files are still there.
    for _ in 0..2 {
        let used = host.space(of).await.unwrap();
        assert!((5 * MB..6 * MB).contains(&used.container_bytes), "{used:?}");
        assert_eq!(used.volumes.keys().collect::<Vec<_>>(), [&volume]);
        assert!((9 * MB..10 * MB).contains(&used.volumes[&volume]), "{used:?}");
        host.stop(&id, Duration::ZERO).await.unwrap();
    }
    // Asking must not make a volume, and leaves no container behind.
    assert!(try_docker(&["volume", "inspect", &missing]).is_err());
    let name = format!("name=podnest-space-{service}");
    assert_eq!(docker(&["ps", "-aq", "--filter", &name]), "");

    // A volume of another environment is not read.
    let of = SpaceOf { environment_id: "env_other", ..of };
    assert!(host.space(of).await.unwrap().volumes.is_empty());
}
