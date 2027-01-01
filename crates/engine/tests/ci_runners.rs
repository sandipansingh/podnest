//! GitHub Actions jobs in containers of their own. A stand-in takes the place of GitHub, and a small
//! script that of its program. They need Docker.

mod git_host;
mod world;

use std::{
    fs,
    process::{Command, Output},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use git_host::{KEY, TOKEN};
use podnest_actions::areas::ci_runners::{self, ChangeCiRunner, CiRunnerSetup};
use podnest_core::new_id;
use podnest_db::{
    entities::connections,
    kinds::ConnectionKind,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use podnest_engine::ci_runners::look;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::MutexGuard, time::sleep};
use world::{World, docker, registry::Registry, run};

const REPO: &str = "acme/shop";
const MINUTE: Duration = Duration::from_secs(60);
/// What signs GitHub's program in.
const CONFIG: &str = "am9iLWNvbmZpZw==";

#[derive(Default)]
struct Hub {
    down: bool,
    /// The ID of the repository.
    number: u64,
    /// Each with its labels and the repository its code comes from.
    waiting: Vec<(Vec<&'static str>, &'static str)>,
    /// ID, name and whether it works.
    runners: Vec<(u64, String, bool)>,
    asked: Vec<Value>,
}

type Shared = Arc<Mutex<Hub>>;

#[derive(Deserialize)]
struct Wanted {
    status: Option<String>,
    page: Option<u32>,
}

async fn repo(State(hub): State<Shared>) -> Json<Value> {
    Json(json!({ "id": hub.lock().unwrap().number }))
}

async fn runs(
    State(hub): State<Shared>,
    Query(wanted): Query<Wanted>,
) -> (StatusCode, Json<Value>) {
    let hub = hub.lock().unwrap();
    if hub.down {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
    }
    let run = |(id, (_, from)): (usize, &(Vec<&str>, &str))| json!({ "id": id, "head_repository": { "full_name": from } });
    let all: Vec<_> = match wanted.status.as_deref() {
        Some("queued") => hub.waiting.iter().enumerate().map(run).collect(),
        _ => Vec::new(),
    };
    (StatusCode::OK, Json(json!({ "workflow_runs": all })))
}

async fn jobs(State(hub): State<Shared>, Path(run): Path<usize>) -> Json<Value> {
    let labels = &hub.lock().unwrap().waiting[run].0;
    Json(json!({ "jobs": [{ "id": run, "status": "queued", "labels": labels }] }))
}

async fn runners(State(hub): State<Shared>, Query(wanted): Query<Wanted>) -> Json<Value> {
    let hub = hub.lock().unwrap();
    let all = hub.runners.iter().filter(|_| wanted.page == Some(1));
    let all: Vec<_> =
        all.map(|(id, name, busy)| json!({ "id": id, "name": name, "busy": busy })).collect();
    Json(json!({ "runners": all }))
}

async fn add(State(hub): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    let mut hub = hub.lock().unwrap();
    let id = 100 + hub.asked.len() as u64;
    hub.runners.push((id, body["name"].as_str().unwrap().to_owned(), false));
    hub.asked.push(body);
    Json(json!({ "runner": { "id": id }, "encoded_jit_config": CONFIG }))
}

async fn remove(State(hub): State<Shared>, Path(id): Path<u64>) -> StatusCode {
    let mut hub = hub.lock().unwrap();
    if hub.runners.iter().any(|(runner, _, busy)| *runner == id && *busy) {
        return StatusCode::UNPROCESSABLE_ENTITY;
    }
    hub.runners.retain(|(runner, ..)| *runner != id);
    StatusCode::NO_CONTENT
}

/// They all use the same name for the program's image, as one server does.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Bench {
    world: World,
    hub: Shared,
    image: String,
    id: String,
    _registry: Registry,
    _alone: MutexGuard<'static, ()>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        for name in self.containers() {
            let _ = Command::new("docker").args(["rm", "-f", &name]).output();
        }
        let _ = Command::new("docker").args(["rmi", "-f", "podnest-ci-runner:latest"]).output();
    }
}

impl Bench {
    async fn new(at_once: u32) -> Self {
        Self::on(World::new().await, at_once).await
    }

    async fn on(world: World, at_once: u32) -> Self {
        let _alone = ONE_AT_A_TIME.lock().await;
        let hub = Shared::default();
        let actions = "/api/v3/repos/acme/shop/actions";
        let router = Router::new()
            .route("/api/v3/repos/acme/shop", get(repo))
            .route("/api/v3/repos/acme/shop/installation", get(async || Json(json!({ "id": 7 }))))
            .route(
                "/api/v3/app/installations/7/access_tokens",
                post(async || Json(json!({ "token": TOKEN }))),
            )
            .route(&format!("{actions}/runs"), get(runs))
            .route(&format!("{actions}/runs/{{run}}/jobs"), get(jobs))
            .route(&format!("{actions}/runners"), get(runners))
            .route(&format!("{actions}/runners/generate-jitconfig"), post(add))
            .route(&format!("{actions}/runners/{{id}}"), delete(remove))
            .with_state(hub.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });

        // Not with the action, because that refuses the address of this machine.
        let connection_id = new_id("con");
        let settings = json!({ "url": url, "app_id": "4711", "private_key": *KEY }).to_string();
        let place = format!("connections:{connection_id}");
        let sealed = world.cx.secrets.seal(settings.as_bytes(), &place).unwrap();
        let row = connections::ActiveModel {
            id: Set(connection_id.clone()),
            team_id: Set(world.team.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set("github".into()),
            name: Set("GitHub".into()),
            settings_sealed: Set(sealed.into()),
            status: Set("unchecked".into()),
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let setup = json!({
            "connection_id": connection_id, "repo": REPO, "at_once": at_once,
            "memory_mb": 512, "cpu_milli": 500,
        });
        let setup: CiRunnerSetup = serde_json::from_value(setup).unwrap();
        let id = world.act(ChangeCiRunner::create(setup)).await.id;
        world.more.lock().unwrap().push(id.clone());

        let _registry = Registry::start().await;
        let image = format!("{}/runner:latest", _registry.address);
        publish(&image, "one");
        Self { world, hub, image, id, _registry, _alone }
    }

    async fn look(&self) {
        look(&self.world.engine, &self.image).await.unwrap();
    }

    fn wait_for(&self, jobs: &[(&[&'static str], &'static str)]) {
        let jobs = jobs.iter().map(|(labels, from)| (labels.to_vec(), *from));
        self.hub.lock().unwrap().waiting = jobs.collect();
    }

    /// The names of the containers, stopped ones too.
    fn containers(&self) -> Vec<String> {
        let label = format!("label=dev.podnest.ci_runner={}", self.id);
        let names = docker(&["ps", "-a", "--filter", &label, "--format", "{{.Names}}"]);
        names.split_whitespace().map(str::to_owned).collect()
    }

    fn busy(&self, name: &str, busy: bool) {
        for runner in &mut self.hub.lock().unwrap().runners {
            if runner.1 == name {
                runner.2 = busy;
            }
        }
    }

    async fn found(&self) -> Option<ci_runners::State> {
        ci_runners::state(self.world.cx.db.read(), &self.id).await.unwrap()
    }

    fn pass(&self, minutes: u32) {
        self.world.team.clock.advance(MINUTE * minutes);
    }
}

/// A program that does nothing until somebody writes /tmp/done. If somebody writes /tmp/event, it
/// gets a job, and goes on after a refusal, as GitHub's does for steps with "if: always()".
fn publish(image: &str, text: &str) {
    let folder = tempfile::tempdir().unwrap();
    let program = "#!/bin/bash\ndocker ps >/tmp/docker 2>&1 || echo refused >>/tmp/docker\n\
                   touch /tmp/ready\nuntil [ -e /tmp/done ]; do\n  if [ -e /tmp/event ]; then\n    \
                   GITHUB_EVENT_PATH=/tmp/event GITHUB_REPOSITORY=acme/shop \
                   bash -e \"$ACTIONS_RUNNER_HOOK_JOB_STARTED\" || true\n    \
                   echo a step runs\n    rm /tmp/event\n  fi\n  sleep 0.1\ndone\n";
    fs::write(folder.path().join("run.sh"), program).unwrap();
    let file = format!(
        "FROM debian:12\nLABEL text={text}\nCOPY --chmod=755 run.sh /home/runner/\nUSER 1001\n"
    );
    fs::write(folder.path().join("Dockerfile"), file).unwrap();
    docker(&["build", "-q", "-t", image, &folder.path().display().to_string()]);
    docker(&["push", "-q", image]);
    docker(&["rmi", image]);
}

async fn until(what: &str, is: impl Fn() -> bool) {
    for _ in 0..100 {
        if is() {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{what}: that did not happen");
}

fn has(container: &str, file: &str) -> bool {
    let test = Command::new("docker").args(["exec", container, "test", "-e", file]).output();
    test.unwrap().status.success()
}

#[test]
fn another_repository_of_the_same_name_gets_no_runner() {
    run(async {
        let bench = Bench::new(1).await;
        bench.hub.lock().unwrap().number = 1;
        // The first look remembers it, also if there is no job yet.
        bench.look().await;
        bench.hub.lock().unwrap().number = 2;
        bench.wait_for(&[(&["podnest"], REPO)]);
        bench.look().await;
        assert_eq!(bench.containers().len(), 0);
        let problem = bench.found().await.unwrap().problem.unwrap();
        assert!(problem.contains("another repository"), "{problem}");

        bench.hub.lock().unwrap().number = 1;
        bench.look().await;
        assert_eq!(bench.containers().len(), 1);
        assert_eq!(bench.found().await.unwrap().problem, None);
    });
}

#[test]
fn each_job_gets_a_container_that_is_thrown_away() {
    run(async {
        let bench = Bench::new(2).await;
        bench.look().await;
        assert_eq!(bench.containers().len(), 0);

        // Only the first is for this runner.
        bench.wait_for(&[
            (&["self-hosted", "podnest"], REPO),
            (&["podnest"], "stranger/shop"),
            (&["ubuntu-latest"], REPO),
        ]);
        bench.look().await;
        let all = bench.containers();
        let [first] = &all[..] else { panic!("not one container: {all:?}") };
        // It still waits for GitHub to give it the job, so no second one is started for that.
        bench.look().await;
        assert_eq!(bench.containers(), all);
        assert_eq!(bench.found().await.unwrap().running, 1);
        let asked = json!([{
            "name": first, "runner_group_id": 1, "labels": ["self-hosted", "linux", "podnest"],
        }]);
        assert_eq!(json!(bench.hub.lock().unwrap().asked), asked);

        // It works, and there is one more job. A third would be too many.
        bench.busy(first, true);
        bench.wait_for(&[(&["podnest"], REPO), (&["podnest"], REPO)]);
        bench.look().await;
        let all = bench.containers();
        assert_eq!(all.len(), 2, "{all:?}");
        for name in &all {
            bench.busy(name, true);
        }
        bench.look().await;
        assert_eq!(bench.containers().len(), 2);

        // Its job is done. Nothing of it is left.
        bench.wait_for(&[]);
        until("the program runs", || has(first, "/tmp/ready")).await;
        docker(&["exec", first, "touch", "/tmp/done"]);
        until("the program ends", || world::runs(first) == Some(false)).await;
        bench.look().await;
        let left = bench.containers();
        assert!(left.len() == 1 && !left.contains(first), "{left:?}");
        assert_eq!(bench.found().await.unwrap().running, 1);
    });
}

#[test]
fn a_job_has_no_way_to_the_server() {
    run(async {
        let bench = Bench::new(1).await;
        bench.wait_for(&[(&["podnest"], REPO)]);
        bench.look().await;
        let name = bench.containers().remove(0);
        let all: Value = serde_json::from_str(&docker(&["inspect", &name])).unwrap();
        let (host, config) = (&all[0]["HostConfig"], &all[0]["Config"]);
        assert_eq!(all[0]["Mounts"], json!([]));
        assert_eq!((&host["Binds"], &host["Privileged"]), (&Value::Null, &json!(false)));
        assert_eq!(host["CapAdd"], json!([]));
        assert_eq!(host["SecurityOpt"], json!(["no-new-privileges"]));
        assert_eq!(host["Memory"], json!(512 * 1024 * 1024));
        assert_eq!(host["NanoCpus"], json!(500_000_000));
        assert_eq!(host["PortBindings"], json!({}));
        assert_eq!(host["RestartPolicy"]["Name"], "no");
        assert!(config["Env"].to_string().contains(CONFIG));

        // Alone in a network that the firewall lets out to the internet only.
        let network = format!("podnest-{}", bench.id);
        let networks = all[0]["NetworkSettings"]["Networks"].as_object().unwrap();
        assert_eq!(networks.keys().collect::<Vec<_>>(), [&network]);
        let bridge = "{{index .Options \"com.docker.network.bridge.name\"}}";
        let bridge = docker(&["network", "inspect", "-f", bridge, &network]);
        assert!(bridge.starts_with("podnest-x"), "{bridge}");

        until("the program runs", || has(&name, "/tmp/ready")).await;
        let said = docker(&["exec", &name, "cat", "/tmp/docker"]);
        assert!(said.contains("have no Docker") && said.ends_with("refused"), "{said}");
        let secrets = docker(&["logs", &name]);
        assert!(!secrets.contains(CONFIG), "{secrets}");
    });
}

#[test]
fn a_refused_job_ends_with_its_whole_container() {
    run(async {
        let bench = Bench::new(1).await;
        bench.wait_for(&[(&["podnest"], REPO)]);
        bench.look().await;
        let name = bench.containers().remove(0);
        until("the program runs", || has(&name, "/tmp/ready")).await;
        // This image has no jq, so the event cannot be read.
        docker(&["exec", &name, "sh", "-c", "echo {} >/tmp/event"]);
        let state = ["inspect", "-f", "{{.State.Running}}", &name];
        until("the container ended", || docker(&state) == "false").await;
        let said = docker(&["logs", &name]);
        assert!(said.contains("Podnest stopped this job"), "{said}");
        assert!(!said.contains("a step runs"), "{said}");
    });
}

#[test]
fn one_that_gets_no_job_goes_away_but_one_that_works_stays() {
    run(async {
        let bench = Bench::new(1).await;
        bench.wait_for(&[(&["podnest"], REPO)]);
        bench.look().await;
        let first = bench.containers();
        bench.wait_for(&[]);
        bench.pass(4);
        bench.look().await;
        assert_eq!(bench.containers(), first);
        bench.pass(2);
        bench.look().await;
        assert_eq!(bench.containers().len(), 0);
        assert_eq!(bench.hub.lock().unwrap().runners, []);

        bench.wait_for(&[(&["podnest"], REPO)]);
        bench.look().await;
        let second = bench.containers();
        bench.busy(&second[0], true);
        bench.pass(300);
        // What GitHub says now does not matter to a job that runs.
        bench.hub.lock().unwrap().down = true;
        bench.look().await;
        assert_eq!(bench.containers(), second);
        let problem = bench.found().await.unwrap().problem.unwrap();
        assert!(problem.contains("GitHub"), "{problem}");
        bench.hub.lock().unwrap().down = false;
        bench.look().await;
        assert_eq!(bench.found().await.unwrap().problem, None);

        // Nothing runs for ever, though.
        bench.wait_for(&[]);
        bench.pass(61);
        bench.look().await;
        assert_eq!(bench.containers().len(), 0);
    });
}

#[test]
fn deleting_a_runner_stops_its_jobs() {
    run(async {
        both(|db| async move {
            let bench = Bench::on(World::on(db).await, 1).await;
            bench.wait_for(&[(&["podnest"], REPO)]);
            bench.look().await;
            let name = bench.containers().remove(0);
            bench.busy(&name, true);
            // Repair looks after the apps, and leaves these alone.
            podnest_engine::repair::repair(&bench.world.engine).await.unwrap();
            assert_eq!(world::runs(&name), Some(true));
            bench.world.act(ChangeCiRunner::delete(&bench.id)).await;
            bench.look().await;
            assert_eq!(bench.containers().len(), 0);
            assert_eq!(bench.found().await, None);
        })
        .await;
    });
}

#[test]
fn a_new_program_is_fetched_once_a_day() {
    run(async {
        let bench = Bench::new(1).await;
        let text = || {
            let name = bench.containers().remove(0);
            docker(&["inspect", "-f", "{{index .Config.Labels \"text\"}}", &name])
        };
        let next = async || {
            bench.wait_for(&[]);
            bench.pass(6);
            bench.look().await;
            assert_eq!(bench.containers().len(), 0);
            bench.wait_for(&[(&["podnest"], REPO)]);
            bench.look().await;
        };
        next().await;
        assert_eq!(text(), "one");
        publish(&bench.image, "two");
        next().await;
        assert_eq!(text(), "one");
        bench.pass(24 * 60);
        next().await;
        assert_eq!(text(), "two");
        // Without an answer from the registry, the one that is there goes on.
        bench.wait_for(&[]);
        bench.pass(24 * 60);
        bench.look().await;
        bench.wait_for(&[(&["podnest"], REPO)]);
        look(&bench.world.engine, "127.0.0.1:1/gone:latest").await.unwrap();
        assert_eq!(text(), "two");
    });
}

fn job_started(repo: &str, event: &str) -> Output {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("event.json");
    fs::write(&file, event).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/ci_runners/job-started.sh");
    let mut bash = Command::new("bash");
    bash.arg(script).env("GITHUB_EVENT_PATH", file).env("GITHUB_REPOSITORY", repo);
    bash.output().unwrap()
}

#[test]
fn code_from_a_fork_is_refused_before_it_runs() {
    let pull = |from: Value| json!({ "pull_request": { "head": { "repo": from } } }).to_string();
    let after =
        |from: &str| json!({ "workflow_run": { "head_repository": { "full_name": from } } });
    let from = |name: &str| json!({ "full_name": name });
    for event in [
        json!({ "ref": "refs/heads/main" }).to_string(),
        json!({ "schedule": "0 3 * * *" }).to_string(),
        pull(from("Acme/Shop")),
        after(REPO).to_string(),
    ] {
        let out = job_started(REPO, &event);
        assert!(out.status.success(), "{event}: {out:?}");
    }
    for event in [
        pull(from("stranger/shop")),
        // The fork was deleted.
        pull(Value::Null),
        after("stranger/shop").to_string(),
        "not JSON".to_owned(),
        String::new(),
    ] {
        let out = job_started(REPO, &event);
        assert!(!out.status.success(), "{event}: {out:?}");
    }
    let said = job_started(REPO, &pull(from("stranger/shop"))).stdout;
    let said = String::from_utf8(said).unwrap();
    assert!(said.starts_with("::error::") && said.contains("stranger/shop"), "{said}");
}
