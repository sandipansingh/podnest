//! Scheduled jobs in real containers and on the server. They need Docker.

mod world;

use std::{collections::BTreeMap, process::Command, sync::Arc, time::Duration};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        compose::{CreateCompose, Stack},
        crons::{
            ChangeCron, CreateCron, CreateServerCron, CronSpec, DeleteCron, DeleteServerCron,
            RunCron, RunServerCron, STOPPED, StopCron, StopServerCron,
        },
        deploys::{CreateDeploy, StartApp, StopApp},
        services::DeleteService,
        teams::limits::{Amounts, CreateLimit},
    },
    testing::Team,
};
use podnest_core::{ContainerSpec, new_id};
use podnest_db::{
    entities::{alerts, cron_runs, crons, jobs, services},
    kinds::{AlertState, CronReason, CronState, DeployState, JobState, ScopeType, ServiceKind},
    queue,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, QueryOrder,
    },
    testing::both,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    compose,
    crons::start_due,
    host::LocalHost,
    network,
    repair::repair,
    routes::Caddy,
    work::Work,
};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use world::{App, World, docker, run, runs};

const HOUR: Duration = Duration::from_secs(3600);

fn hourly(command: &str) -> CronSpec {
    CronSpec::new("Job", "0 * * * *", command)
}

impl World {
    async fn cron(&self, service: &str, spec: CronSpec) -> String {
        self.act(CreateCron::new(service, spec)).await.id
    }

    /// Goes to this much after the time when the job is due.
    async fn go_to(&self, cron: &str, after: Duration) {
        let row = crons::Entity::find_by_id(cron).one(self.cx.db.read()).await.unwrap().unwrap();
        let left = row.next_at.unwrap() - self.cx.clock.now_ms();
        self.team.clock.advance(Duration::from_millis(left.max(0) as u64) + after);
    }

    /// Lets it become due, and waits until everything is done.
    async fn due(&self, cron: &str, after: Duration) {
        self.go_to(cron, after).await;
        start_due(&self.engine).await.unwrap();
        self.finish().await;
    }

    async fn runs(&self, cron: &str) -> Vec<cron_runs::Model> {
        cron_runs::Entity::find()
            .filter(cron_runs::Column::CronId.eq(cron))
            .order_by_asc(cron_runs::Column::Id)
            .all(self.cx.db.read())
            .await
            .unwrap()
    }

    async fn last(&self, cron: &str) -> cron_runs::Model {
        self.runs(cron).await.pop().expect("a run")
    }

    async fn run_now(&self, cron: &str) -> cron_runs::Model {
        self.act(RunCron::new(cron)).await;
        self.finish().await;
        self.last(cron).await
    }

    async fn run_on_server_now(&self, cron: &str) -> cron_runs::Model {
        self.act(RunServerCron::new(cron)).await;
        self.finish().await;
        self.last(cron).await
    }

    async fn change(&self, cron: &str, change: impl FnOnce(&mut ChangeCron)) {
        let mut new = ChangeCron::new(cron);
        change(&mut new);
        self.act(new).await;
    }

    /// Every message about scheduled jobs, the oldest first.
    async fn told(&self) -> Vec<Value> {
        let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let jobs = jobs.all(self.cx.db.read()).await.unwrap().into_iter().map(|job| job.payload.0);
        jobs.filter(|job| job["handler"] == "notify" && job["failed_tries"] == 0)
            .map(|job| job["notice"].clone())
            .filter(|notice| notice["event"].as_str().unwrap().starts_with("cron."))
            .collect()
    }

    async fn events(&self) -> Vec<String> {
        let told = self.told().await;
        told.iter().map(|notice| notice["event"].as_str().unwrap().to_owned()).collect()
    }

    /// The alerts about scheduled jobs.
    async fn alerts(&self) -> Vec<alerts::Model> {
        alerts::Entity::find()
            .filter(alerts::Column::Rule.starts_with("cron.failed:"))
            .order_by_asc(alerts::Column::Id)
            .all(self.cx.db.read())
            .await
            .unwrap()
    }

    /// Starts a run and comes back while its command goes on.
    async fn start_now(&self, cron: &str, container: &str) {
        self.act(RunCron::new(cron)).await;
        self.work.look().await.unwrap();
        until("the start", || count(container) > 0).await;
    }
}

/// Returns the name of its container.
async fn deploy(app: &App<'_>) -> String {
    // The same files would be the same image, which another test then removes at its end.
    app.push_text(&new_id("text"));
    let deploy = app.deploy().await;
    assert_eq!(deploy.reason, None);
    deploy.id
}

/// How often the command wrote a line into its file.
fn count(container: &str) -> usize {
    let out = Command::new("docker").args(["exec", container, "cat", "/tmp/ran"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().count()
}

fn sleeps(container: &str) -> bool {
    docker(&["exec", container, "ps"]).contains("sleep 300")
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(40), "it takes too long: {what}");
        sleep(Duration::from_millis(200)).await;
    }
}

fn state(run: &cron_runs::Model) -> (CronReason, CronState) {
    (run.reason, run.state)
}

#[test]
fn a_job_runs_when_it_is_due() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("API_KEY", "hunter2-hunter2").await;
        deploy(&app).await;
        let cron = world.cron(&app.id, hourly("echo key $API_KEY; echo bad >&2; pwd")).await;

        start_due(&world.engine).await.unwrap();
        assert!(world.runs(&cron).await.is_empty(), "it is too early");
        world.due(&cron, Duration::from_secs(2)).await;
        let all = world.runs(&cron).await;
        let [run] = &*all else { panic!("{all:?}") };
        assert_eq!(state(run), (CronReason::Schedule, CronState::Done), "{run:?}");
        assert_eq!((run.exit_code, run.message.as_deref()), (Some(0), None));
        assert_eq!(run.output.as_deref(), Some("key ***\nbad\n/"));
        assert!(run.started_at.is_some() && run.finished_at.is_some());

        // Once for each time.
        start_due(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(world.runs(&cron).await.len(), 1);
        world.due(&cron, Duration::ZERO).await;
        assert_eq!(world.runs(&cron).await.len(), 2);

        let mut change = ChangeCron::new(&cron);
        change.command = Some("echo no; exit 3".into());
        world.act(change).await;
        let run = world.run_now(&cron).await;
        assert_eq!(state(&run), (CronReason::Manual, CronState::Failed));
        assert_eq!((run.exit_code, run.output.as_deref()), (Some(3), Some("no")));
        assert!(run.message.unwrap().contains('3'));

        // What it leaves in the background does not keep it from ending.
        let mut change = ChangeCron::new(&cron);
        change.command = Some("sleep 300 & echo started".into());
        world.act(change).await;
        let run = world.run_now(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Done, Some("started")));

        let mut off = ChangeCron::new(&cron);
        off.enabled = Some(false);
        world.act(off).await;
        world.team.clock.advance(5 * HOUR);
        start_due(&world.engine).await.unwrap();
        assert_eq!(world.runs(&cron).await.len(), 4);
    }));
}

/// "A user's scheduled task was missed" in docs/design.md.
#[test]
fn a_job_that_was_missed_is_skipped_or_runs_once_late() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let app = world.app("shop").await;
        let service = app.id.clone();
        let live = deploy(&app).await;
        let skips = world.cron(&service, hourly("echo skips >> /tmp/ran")).await;
        let late = CronSpec { run_if_missed: true, ..hourly("echo late >> /tmp/ran") };
        let late = world.cron(&service, late).await;

        // The server is off for five hours.
        world.due(&skips, 5 * HOUR + Duration::from_secs(600)).await;
        let all = world.runs(&skips).await;
        let [run] = &*all else { panic!("{all:?}") };
        assert_eq!(state(run), (CronReason::Schedule, CronState::Skipped));
        assert!(run.message.as_ref().unwrap().contains("not running") && run.started_at.is_none());
        let all = world.runs(&late).await;
        let [run] = &*all else { panic!("{all:?}") };
        assert_eq!(state(run), (CronReason::Missed, CronState::Done), "{run:?}");
        assert_eq!(docker(&["exec", &live, "cat", "/tmp/ran"]), "late");

        // Another restart does not run it again.
        world.restart_engine();
        start_due(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!((world.runs(&skips).await.len(), world.runs(&late).await.len()), (1, 1));

        // Both are back in their rhythm.
        world.due(&skips, Duration::ZERO).await;
        assert_eq!(state(&world.last(&skips).await), (CronReason::Schedule, CronState::Done));
        assert_eq!(state(&world.last(&late).await), (CronReason::Schedule, CronState::Done));

        // The server goes off right after a run was saved, and before it starts.
        world.go_to(&skips, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        world.team.clock.advance(Duration::from_secs(1800));
        world.finish().await;
        assert_eq!(world.last(&skips).await.state, CronState::Skipped);
        assert_eq!(world.last(&late).await.state, CronState::Done);
        assert_eq!(count(&live), 4);
    }));
}

#[test]
fn a_late_run_waits_until_its_app_is_back() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        let spec = CronSpec { run_if_missed: true, ..hourly("echo x") };
        let cron = world.cron(&app.id, spec).await;
        // As right after the server was switched on.
        docker(&["stop", "-t", "0", &live]);
        world.go_to(&cron, Duration::from_secs(600)).await;
        start_due(&world.engine).await.unwrap();
        world.work.look().await.unwrap();
        sleep(Duration::from_secs(2)).await;
        let run = world.last(&cron).await;
        assert_eq!((run.state, run.started_at), (CronState::Waiting, None));
        docker(&["start", &live]);
        world.finish().await;
        assert_eq!(state(&world.last(&cron).await), (CronReason::Missed, CronState::Done));
    });
}

#[test]
fn a_job_does_not_run_beside_itself_unless_it_may() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        let command = "echo x >> /tmp/ran; while ! [ -e /tmp/go ]; do sleep 0.2; done";
        let cron = world.cron(&app.id, hourly(command)).await;
        world.start_now(&cron, &live).await;
        world.go_to(&cron, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        let skipped = world.last(&cron).await;
        assert_eq!(skipped.state, CronState::Skipped);
        assert!(skipped.message.unwrap().contains("not done yet"));

        let mut change = ChangeCron::new(&cron);
        change.overlap = Some(true);
        world.act(change).await;
        world.go_to(&cron, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        world.work.look().await.unwrap();
        until("the second start", || count(&live) == 2).await;
        docker(&["exec", &live, "touch", "/tmp/go"]);
        world.finish().await;
        let states: Vec<_> = world.runs(&cron).await.iter().map(|run| run.state).collect();
        assert_eq!(states, [CronState::Done, CronState::Skipped, CronState::Done]);
    });
}

#[test]
fn a_command_is_not_started_again_after_a_restart() {
    run(async {
        let mut world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        let service = app.id.clone();
        let command = "echo x >> /tmp/ran; while ! [ -e /tmp/go ]; do sleep 0.2; done";
        let spec = CronSpec { run_if_missed: true, limit_minutes: 600, ..hourly(command) };
        let cron = world.act(CreateCron::new(&service, spec)).await.id;
        world.start_now(&cron, &live).await;

        world.work.kill();
        world.restart_engine();
        world.go_to(&cron, Duration::from_secs(600)).await;
        start_due(&world.engine).await.unwrap();
        let found = queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        assert_eq!(found.again.len(), 1);
        world.work.look().await.unwrap();
        sleep(Duration::from_secs(3)).await;
        // The command still goes on in the app, so the one that was missed waits for it.
        assert_eq!((count(&live), world.runs(&cron).await.len()), (1, 1));
        let run = world.last(&cron).await;
        assert_eq!(run.state, CronState::Running, "{run:?}");

        docker(&["exec", &live, "touch", "/tmp/go"]);
        world.finish().await;
        let first = world.last(&cron).await;
        assert_eq!(first.state, CronState::Failed);
        assert!(first.message.unwrap().contains("restarted"));
        start_due(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(state(&world.last(&cron).await), (CronReason::Missed, CronState::Done));
        assert_eq!(count(&live), 2);
    });
}

#[test]
fn a_command_that_takes_too_long_is_stopped() {
    run(async {
        let mut world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        let service = app.id.clone();
        // It does not want to end, and neither does what it started.
        let command = "trap '' TERM; echo x >> /tmp/ran; sh -c 'sleep 300; true' & sleep 300; wait";
        let cron = world.act(CreateCron::new(&service, hourly(command))).await.id;
        world.start_now(&cron, &live).await;
        assert!(sleeps(&live));
        world.work.kill();
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(3601));
        queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        world.finish().await;
        let run = world.runs(&cron).await.remove(0);
        assert_eq!(run.state, CronState::Failed);
        assert!(run.message.unwrap().contains("longer than 60 minutes"));
        assert!(!sleeps(&live));
        assert_eq!(docker(&["inspect", "-f", "{{.State.Running}}", &live]), "true");
    });
}

#[test]
#[ignore = "takes a minute"]
fn a_command_is_stopped_after_a_minute() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        let spec = CronSpec { limit_minutes: 1, ..hourly("echo begin; sleep 300") };
        let cron = world.cron(&app.id, spec).await;
        let run = world.run_now(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Failed, Some("begin")));
        assert!(run.message.unwrap().contains("longer than 1 minute."));
        assert!(!sleeps(&live));
    });
}

#[test]
fn deleting_a_job_stops_its_command() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        let cron = world.cron(&app.id, hourly("echo x >> /tmp/ran; sleep 300")).await;
        world.start_now(&cron, &live).await;
        world.act(DeleteCron::new(cron)).await;
        until("the end", || !sleeps(&live)).await;
    });
}

#[test]
fn a_run_that_a_person_stops_ends_and_the_next_one_starts() {
    run(async {
        let mut world = World::new().await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        let service = app.id.clone();
        let live = deploy(&app).await;
        let command = "echo begin; echo x >> /tmp/ran; sleep 300";
        let cron = world.cron(&service, hourly(command)).await;

        // At its time, because nobody would hear of one that was started by hand anyway.
        world.go_to(&cron, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        world.work.look().await.unwrap();
        until("the start", || sleeps(&live)).await;
        let asked = Instant::now();
        let run = world.last(&cron).await;
        world.act(StopCron::new(&run.id)).await;
        world.finish().await;
        assert!(asked.elapsed() < Duration::from_secs(15), "{:?}", asked.elapsed());
        assert!(!sleeps(&live));
        let run = world.last(&cron).await;
        assert_eq!((run.state, run.message.as_deref()), (CronState::Stopped, Some(STOPPED)));
        assert_eq!((run.output.as_deref(), run.exit_code), (Some("begin"), None));
        assert!(world.alerts().await.is_empty() && world.told().await.is_empty());

        // Also when Podnest restarts between the question and the end.
        world.start_now(&cron, &live).await;
        until("the second start", || sleeps(&live)).await;
        world.work.kill();
        let run = world.last(&cron).await;
        world.act(StopCron::new(&run.id)).await;
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(600));
        queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        world.finish().await;
        assert!(!sleeps(&live));
        let run = world.last(&cron).await;
        assert_eq!((run.state, run.message.as_deref()), (CronState::Stopped, Some(STOPPED)));

        world.change(&cron, |change| change.command = Some("echo fine".into())).await;
        world.due(&cron, Duration::ZERO).await;
        let run = world.last(&cron).await;
        assert_eq!(state(&run), (CronReason::Schedule, CronState::Done), "{run:?}");
    });
}

/// Root in a container cannot read the env vars of another user, and some programs empty them.
#[test]
fn a_command_ends_whatever_it_did_to_its_user_and_env_vars() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        for command in [
            "su nobody -s /bin/sh -c 'sleep 300; true'",
            "env -i /bin/sh -c 'sleep 300; true'",
            "env -i setsid sh -c 'sleep 300; true'",
            // It is asked first, and what remains after that is still found.
            "trap '' TERM; su nobody -s /bin/sh -c 'sleep 300; sleep 300'",
            "env -i /bin/sh -c \"trap '' TERM; sleep 300; sleep 300\" & sleep 300",
        ] {
            let cron = world.cron(&app.id, hourly(command)).await;
            world.act(RunCron::new(&cron)).await;
            world.work.look().await.unwrap();
            until("the start", || sleeps(&live)).await;
            let run = world.last(&cron).await;
            world.act(StopCron::new(&run.id)).await;
            world.finish().await;
            let run = world.last(&cron).await;
            assert_eq!(run.state, CronState::Stopped, "{command}: {run:?}");
            assert!(!sleeps(&live), "{command}: {}", docker(&["exec", &live, "ps"]));
        }
        // Nothing of Podnest's own stays either.
        until("the shells end", || !docker(&["exec", &live, "ps"]).contains("podnest")).await;

        // The same for what stays behind when the command itself is over.
        for command in [
            "su nobody -s /bin/sh -c 'sleep 300; true' & sleep 1; echo started",
            "env -i /bin/sh -c 'sleep 300; true' & echo started",
        ] {
            let cron = world.cron(&app.id, hourly(command)).await;
            let run = world.run_now(&cron).await;
            assert_eq!((run.state, run.output.as_deref()), (CronState::Done, Some("started")));
            assert!(!sleeps(&live), "{command}: {}", docker(&["exec", &live, "ps"]));
        }
    });
}

#[test]
fn what_a_command_writes_is_there_while_it_runs() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("API_KEY", "hunter2-hunter2").await;
        let service = app.id.clone();
        let live = deploy(&app).await;
        let command = "echo key $API_KEY; echo x >> /tmp/ran; printf half; sleep 300";
        let cron = world.cron(&service, hourly(command)).await;
        world.start_now(&cron, &live).await;
        let start = Instant::now();
        let run = loop {
            let run = world.last(&cron).await;
            if run.output.is_some() {
                break run;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "nothing is saved: {run:?}");
            sleep(Duration::from_millis(200)).await;
        };
        assert_eq!(run.state, CronState::Running);
        assert_eq!(run.output.as_deref(), Some("key ***"));

        // It is still there when nobody can read the rest any more.
        world.work.kill();
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(3601));
        queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        world.finish().await;
        // The next one is due by now.
        let run = world.runs(&cron).await.remove(0);
        assert_eq!((run.state, run.output.as_deref()), (CronState::Failed, Some("key ***")));
    }));
}

#[test]
fn a_job_runs_as_the_chosen_user_and_is_still_found() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let app = world.app("shop").await;
        let service = app.id.clone();
        let live = deploy(&app).await;
        let spec = CronSpec { user: Some("33".into()), ..hourly("id -u") };
        let cron = world.cron(&service, spec).await;
        let run = world.run_now(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Done, Some("33")), "{run:?}");

        // It is over its time after a restart, so it has to be found again.
        world
            .change(&cron, |change| change.command = Some("echo x >> /tmp/ran; sleep 300".into()))
            .await;
        world.start_now(&cron, &live).await;
        until("the command", || sleeps(&live)).await;
        world.work.kill();
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(3601));
        queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        world.finish().await;
        // The next one is due by now.
        let run = world.runs(&cron).await.remove(1);
        assert!(run.message.unwrap().contains("longer than 60 minutes"));
        assert!(!sleeps(&live));

        world.change(&cron, |change| change.user = Some("nobody-here".into())).await;
        let run = world.run_now(&cron).await;
        assert_eq!(run.message.as_deref(), Some("This container has no user nobody-here."));
    }));
}

#[test]
fn a_job_in_its_own_container_counts_in_the_limits() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("scripts").await;
        app.set("reach", json!("nobody")).await;
        app.set("only_jobs", json!(true)).await;
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD exit 1\n")]);
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        // The app needs nothing in between, so there is room for one run of 512 MB.
        let limit = CreateLimit::new(ScopeType::Team, &world.team.id, Amounts::memory(1000));
        world.act(limit).await;
        let long = world.cron(&app.id, hourly("sleep 300")).await;
        world.act(RunCron::new(&long)).await;
        world.work.look().await.unwrap();
        let id = world.last(&long).await.id;
        until("the start", || runs(&id) == Some(true)).await;

        let short = world.cron(&app.id, hourly("echo ran")).await;
        world.act(RunCron::new(&short)).await;
        let start = Instant::now();
        while world.last(&short).await.finished_at.is_none() {
            assert!(start.elapsed() < Duration::from_secs(20), "it waits");
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(100)).await;
        }
        let run = world.last(&short).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Skipped, None), "{run:?}");
        assert!(run.message.as_deref().unwrap().contains("1000 MB of memory"), "{run:?}");
        assert_eq!(runs(&run.id), None, "it got a container");

        world.act(StopCron::new(&id)).await;
        world.finish().await;
        assert_eq!(world.run_now(&short).await.output.as_deref(), Some("ran"));
    }));
}

#[test]
fn an_app_that_only_has_jobs_runs_nothing_in_between() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let app = world.app("scripts").await;
        app.set("reach", json!("nobody")).await;
        // It was a worker before, and that one ends.
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD sleep 600\n")]);
        let worker = app.deploy().await;
        assert_eq!(runs(&worker.id), Some(true), "{:?}", worker.reason);
        app.set("stop_first", json!(true)).await;
        app.set("only_jobs", json!(true)).await;
        app.env("TOKEN", "hunter2-hunter2").await;
        let service = app.id.clone();
        // Its own program ends at once, which would fail the deploy of any other app.
        let file = "FROM busybox:1.37\nRUN echo one > /version\nUSER 1000\nCMD exit 1\n";
        app.push(&[("Dockerfile", file)]);
        let live = app.deploy().await;
        assert_eq!(live.state, DeployState::Ready, "{:?}", live.reason);
        assert_eq!(app.live().await.as_deref(), Some(&*live.id));
        assert_eq!((runs(&live.id), runs(&worker.id)), (None, Some(false)));
        // Nothing is missing, so nobody starts it or calls it broken.
        assert_eq!(repair(&world.engine).await.unwrap(), Default::default());

        let command = "cat /version; id -u; echo $TOKEN; echo bad >&2; exit 4";
        let cron = world.cron(&service, hourly(command)).await;
        world.due(&cron, Duration::ZERO).await;
        let run = world.last(&cron).await;
        assert_eq!(run.output.as_deref(), Some("one\n1000\n***\nbad"), "{run:?}");
        assert_eq!((run.state, run.exit_code), (CronState::Failed, Some(4)));
        assert_eq!(runs(&run.id), None, "its container stayed");

        // As another user, and it ends when a person wants it.
        let spec = CronSpec { user: Some("0".into()), ..hourly("id -u; sleep 300; echo no") };
        let cron = world.cron(&service, spec).await;
        world.act(RunCron::new(&cron)).await;
        world.work.look().await.unwrap();
        let id = world.last(&cron).await.id;
        // What it writes is there while it runs.
        let start = Instant::now();
        while world.last(&cron).await.output.as_deref() != Some("0") {
            assert!(start.elapsed() < Duration::from_secs(20), "nothing is saved");
            sleep(Duration::from_millis(200)).await;
        }
        world.act(StopCron::new(&id)).await;
        world.finish().await;
        let run = world.last(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Stopped, Some("0")));
        assert_eq!(runs(&id), None);

        // It goes on while Podnest restarts, and its end is still known.
        let command = "echo begin; sleep 6; echo end";
        let cron = world.cron(&service, hourly(command)).await;
        world.act(RunCron::new(&cron)).await;
        world.work.look().await.unwrap();
        let id = world.last(&cron).await.id;
        until("the start", || runs(&id) == Some(true)).await;
        world.work.kill();
        world.restart_engine();
        assert_eq!(repair(&world.engine).await.unwrap(), Default::default());
        assert_eq!(runs(&id), Some(true));
        world.team.clock.advance(Duration::from_secs(600));
        queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        world.finish().await;
        let run = world.last(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Done, Some("begin\nend")));

        // It ends with its app when a person stops that, and runs again once the app is back.
        let cron = world.cron(&service, hourly("echo on; sleep 300")).await;
        world.act(RunCron::new(&cron)).await;
        world.work.look().await.unwrap();
        let id = world.last(&cron).await.id;
        until("the start", || runs(&id) == Some(true)).await;
        world.act(StopApp { id: service.clone() }).await;
        world.finish().await;
        assert_eq!(runs(&id), None, "it goes on without its app");
        let run = world.last(&cron).await;
        let why = "It was stopped, because its app was stopped.";
        assert_eq!((run.state, run.message.as_deref()), (CronState::Failed, Some(why)));
        assert_eq!(run.output.as_deref(), Some("on"));
        world.act(StartApp { id: service.clone() }).await;
        world.finish().await;
        let cron = world.cron(&service, hourly("echo back")).await;
        assert_eq!(world.run_now(&cron).await.output.as_deref(), Some("back"));

        // A deleted job takes its command with it, and so does a deleted app.
        for whole in [false, true] {
            let cron = world.cron(&service, hourly("sleep 300")).await;
            world.act(RunCron::new(&cron)).await;
            world.work.look().await.unwrap();
            let id = world.last(&cron).await.id;
            until("the start", || runs(&id) == Some(true)).await;
            match whole {
                false => drop(world.act(DeleteCron::new(cron)).await),
                true => drop(world.act(DeleteService { id: service.clone() }).await),
            }
            until("the end", || runs(&id) != Some(true)).await;
        }
    }));
}

#[test]
fn what_a_command_leaves_in_the_background_ends_with_the_run() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app).await;
        let cron = world.cron(&app.id, hourly("sleep 300 & echo started")).await;
        let run = world.run_now(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Done, Some("started")));
        assert!(!sleeps(&live));
    });
}

#[test]
fn a_run_that_was_cut_off_does_not_stay_open() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let cron = world.cron(&app.id, hourly("true")).await;
        let run = world.run_now(&cron).await;
        assert_eq!(run.state, CronState::Failed);
        assert!(run.message.unwrap().contains("shop is not running"));

        let live = deploy(&app).await;
        let mut change = ChangeCron::new(&cron);
        change.command = Some("echo x >> /tmp/ran; echo begin; sleep 300".into());
        world.act(change).await;
        world.start_now(&cron, &live).await;
        docker(&["kill", &live]);
        world.finish().await;
        let run = world.last(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Failed, Some("begin")));
        assert!(run.message.unwrap().contains("cut off"));

        // Interrupted twice: the queue gives the job up.
        world.act(RunCron::new(&cron)).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::update_many()
            .set(jobs::ActiveModel { state: Set(JobState::Failed), ..Default::default() })
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        start_due(&world.engine).await.unwrap();
        let run = world.last(&cron).await;
        assert_eq!(run.state, CronState::Failed);
        assert!(run.message.unwrap().contains("interrupted"));
    });
}

#[test]
fn a_container_without_a_shell_says_so() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let bare = "FROM scratch\nCOPY --from=busybox:1.37-musl /bin/busybox /busybox\n\
                    CMD [\"/busybox\", \"httpd\", \"-f\", \"-p\", \"8080\"]\n";
        app.push(&[("Dockerfile", bare)]);
        assert_eq!(app.deploy().await.reason, None);
        let cron = world.cron(&app.id, hourly("true")).await;
        let run = world.run_now(&cron).await;
        assert!(run.message.unwrap().contains("runs without a shell"));

        // Nor does it keep a run open that was cut off.
        world.act(RunCron::new(&cron)).await;
        let run = world.last(&cron).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let mut begun = run.into_active_model();
        begun.state = Set(CronState::Running);
        begun.started_at = Set(Some(world.cx.clock.now_ms()));
        begun.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.finish().await;
        assert!(world.last(&cron).await.message.unwrap().contains("restarted"));
    });
}

#[test]
fn a_deploy_does_not_cut_off_a_job_in_its_own_copy() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        let first = deploy(&app).await;
        let command = "echo begin; while [ ! -e /go ]; do sleep 1; done; echo end";
        let cron = world.cron(&app.id, CronSpec { own_copy: true, ..hourly(command) }).await;
        world.act(RunCron::new(&cron)).await;
        world.work.look().await.unwrap();
        let id = world.last(&cron).await.id;
        until("the start", || runs(&id) == Some(true)).await;

        app.push_text(&new_id("text"));
        let second = world.act(CreateDeploy::new(&app.id, None)).await.id;
        let start = Instant::now();
        while app.live().await.as_deref() != Some(&*second) {
            assert!(start.elapsed() < Duration::from_secs(90), "the deploy takes too long");
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(200)).await;
        }
        assert_ne!(first, second);
        assert_eq!(runs(&id), Some(true), "the deploy ended it");
        docker(&["exec", &id, "touch", "/go"]);
        world.finish().await;
        let run = world.last(&cron).await;
        assert_eq!((run.state, run.exit_code), (CronState::Done, Some(0)), "{run:?}");
        assert_eq!(run.output.as_deref(), Some("begin\nend"));
        assert_eq!(runs(&id), None);
    }));
}

#[test]
fn a_job_runs_without_a_shell_and_can_be_stopped() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("TOKEN", "hunter2-hunter2").await;
        let bare = "FROM scratch\nCOPY --from=busybox:1.37-musl /bin/busybox /busybox\n\
                    CMD [\"/busybox\", \"httpd\", \"-f\", \"-p\", \"8080\"]\n";
        app.push(&[("Dockerfile", bare)]);
        let live = app.deploy().await;
        assert_eq!(live.reason, None);
        let bare = |command: &str| CronSpec { no_shell: true, ..hourly(command) };
        let result = async |command: &str| {
            let cron = world.cron(&app.id, bare(command)).await;
            let run = world.run_now(&cron).await;
            assert_eq!(runs(&run.id), None, "its container stayed");
            (run.state, run.exit_code, run.output.unwrap_or_default(), run.message)
        };
        let (state, code, output, _) = result("/busybox echo 'a  b' $TOKEN ; id").await;
        assert_eq!((state, code, &*output), (CronState::Done, Some(0), "a  b $TOKEN ; id"));
        let (state, _, output, _) = result("/busybox env").await;
        assert!(state == CronState::Done && output.contains("TOKEN=***"), "{output}");
        let (state, code, ..) = result("/busybox false").await;
        assert_eq!((state, code), (CronState::Failed, Some(1)));
        let (.., message) = result("/nope").await;
        assert_eq!(message.as_deref(), Some("The image has no program /nope."));

        let cron = world.cron(&app.id, bare("/busybox sleep 300")).await;
        world.act(RunCron::new(&cron)).await;
        world.work.look().await.unwrap();
        let id = world.last(&cron).await.id;
        until("the start", || runs(&id) == Some(true)).await;
        world.act(StopCron::new(&id)).await;
        world.finish().await;
        assert_eq!(world.last(&cron).await.state, CronState::Stopped);
        assert_eq!((runs(&id), runs(&live.id)), (None, Some(true)));
    }));
}

#[test]
fn a_job_without_a_shell_runs_beside_a_service_of_a_project() {
    run(async {
        let world = World::new().await;
        let file = "services:\n  db:\n    image: busybox:1.37\n    init: true\n    mem_limit: 64m\n    \
                    environment: { PART: one }\n    volumes: [ 'data:/data' ]\n    \
                    command: ['sh', '-c', 'echo saved > /data/it; sleep 1000']\n\
                    volumes: { data: {} }\n";
        let new = CreateCompose::new(&world.environment, "shop", Stack::new(file));
        let id = world.act(new).await.id;
        world.remember_images(&id);
        let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        assert_eq!(world.deploy(&deploy).await.reason, None);
        let job =
            |command: &str| CronSpec { no_shell: true, part: Some("db".into()), ..hourly(command) };
        let cron = world.cron(&id, job("cat /data/it")).await;
        let run = world.run_now(&cron).await;
        assert_eq!((run.state, run.output.as_deref()), (CronState::Done, Some("saved")), "{run:?}");
        // In the limits it counts as much as its service, and not as the whole project.
        assert_eq!(run.memory_mb, Some(64));

        // Nothing may write to its files once the project is stopped, such as for a backup.
        let cron = world.cron(&id, job("sleep 300")).await;
        world.act(RunCron::new(&cron)).await;
        world.work.look().await.unwrap();
        let run = world.last(&cron).await.id;
        until("the start", || runs(&run) == Some(true)).await;
        compose::stop(&world.engine, &id).await.unwrap();
        assert_ne!(runs(&run), Some(true));
        assert_eq!(runs(&format!("{id}-db")), None);
    });
}

#[test]
fn a_job_runs_in_the_chosen_part_of_a_compose_project() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&app.id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.kind = Set(ServiceKind::Compose);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        network::ensure(&world.cx.db, &*host, &world.environment).await.unwrap();
        let id = &app.id;
        // The last two are there only during an update.
        for (name, part, value) in [
            (format!("{id}-db"), "db", "db"),
            (format!("{id}-web"), "web", "web"),
            (format!("next-{id}-web"), "web", "wrong"),
            (format!("last-{id}-web"), "web", "wrong"),
        ] {
            let spec = ContainerSpec {
                name,
                image: "busybox:1.37".into(),
                env: BTreeMap::from([("PART".into(), value.into())]),
                command: Some(vec!["sleep".into(), "1000".into()]),
                environment_id: world.environment.clone(),
                memory_mb: 64,
                labels: BTreeMap::from([
                    ("dev.podnest.service".into(), app.id.clone()),
                    ("dev.podnest.compose".into(), part.into()),
                ]),
                ..Default::default()
            };
            host.start(&spec).await.unwrap();
        }
        for part in ["web", "db"] {
            let spec = CronSpec { part: Some(part.into()), ..hourly("echo $PART") };
            let cron = world.cron(&app.id, spec).await;
            assert_eq!(world.run_now(&cron).await.output.as_deref(), Some(part));
        }
        let spec = CronSpec { part: Some("mail".into()), ..hourly("true") };
        let cron = world.cron(&app.id, spec).await;
        assert!(world.run_now(&cron).await.message.unwrap().contains("mail is not running"));
    });
}

/// A container that plays the server, because a test must not touch the real one.
struct Server(String);

impl Server {
    /// Makes the engine take it for its server.
    fn start(world: &mut World) -> Self {
        let name = new_id("podnest-test-server");
        docker(&["run", "-d", "--name", &name, "-h", "machine", "busybox:1.37", "sleep", "1000"]);
        let first = docker(&["inspect", "-f", "{{.State.Pid}}", &name]).parse().unwrap();
        let config = &world.config;
        let host = LocalHost::new("/var/run/docker.sock".into(), config).with_first_process(first);
        let caddy = Caddy::new(config.caddy_socket.clone());
        let builder = Arc::new(Builder::new(&new_id("podnest-test-none"), IDLE).unwrap());
        let (cx, config) = (world.cx.clone(), config.clone());
        world.engine = Arc::new(Engine::new(cx, config, Arc::new(host), caddy, builder));
        world.work = Work::new(world.engine.clone());
        Self(name)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-f", "-v", &self.0]).output().ok();
    }
}

#[test]
#[ignore = "needs a privileged container"]
fn a_job_runs_on_the_server_itself() {
    run(async {
        let mut world = World::new().await;
        let server = Server::start(&mut world);
        let on_server = |command: &str| CreateServerCron::new(LOCAL_SERVER, hourly(command));
        let command = "hostname; pwd; id -u; echo $HOME >> /tmp/ran; echo bad >&2; exit 4";
        let cron = world.act(on_server(command)).await.id;
        let run = world.run_on_server_now(&cron).await;
        assert_eq!(run.output.as_deref(), Some("machine\n/root\n0\nbad"), "{run:?}");
        assert_eq!((run.state, run.exit_code), (CronState::Failed, Some(4)));
        assert_eq!(docker(&["exec", &server.0, "cat", "/tmp/ran"]), "/root");

        // The first team hears that it failed at its time, but not what it wrote.
        world.wants_messages().await;
        world.due(&cron, Duration::ZERO).await;
        let told = world.told().await;
        let [notice] = &*told else { panic!("{told:?}") };
        assert!(notice["title"].as_str().unwrap().starts_with("The job \"Job\" on "));
        assert!(notice["text"].as_str().unwrap().contains("code 4"));
        assert!(!notice.to_string().contains("machine"), "{notice}");

        // A person can stop it.
        let cron = world.act(on_server("sleep 300")).await.id;
        let run = world.act(RunServerCron::new(&cron)).await.id;
        world.work.look().await.unwrap();
        until("the start", || sleeps(&server.0)).await;
        world.act(StopServerCron::new(run)).await;
        world.finish().await;
        assert!(!sleeps(&server.0));
        assert_eq!(world.last(&cron).await.state, CronState::Stopped);

        // Also as another user, and it is asked first, so that it can tidy up.
        for command in [
            "su nobody -s /bin/sh -c 'sleep 300; true'",
            "env -i /bin/sh -c 'trap \"echo x >> /tmp/tidy; exit\" TERM; sleep 300 & wait'",
        ] {
            let cron = world.act(on_server(command)).await.id;
            let run = world.act(RunServerCron::new(&cron)).await.id;
            world.work.look().await.unwrap();
            until("the start", || sleeps(&server.0)).await;
            world.act(StopServerCron::new(run)).await;
            world.finish().await;
            assert!(!sleeps(&server.0), "{command}");
            assert_eq!(world.last(&cron).await.state, CronState::Stopped);
        }
        assert_eq!(docker(&["exec", &server.0, "cat", "/tmp/tidy"]), "x");

        // It ends with its job, and nothing of it is left behind.
        let cron = world.act(on_server("echo x >> /tmp/ran; sleep 300")).await.id;
        world.act(RunServerCron::new(&cron)).await;
        world.work.look().await.unwrap();
        until("the start", || sleeps(&server.0)).await;
        world.act(DeleteServerCron::new(cron)).await;
        until("the end", || !sleeps(&server.0)).await;
        until("the container goes", || {
            docker(&["ps", "-aq", "--filter", "label=dev.podnest.part=on-server"]).is_empty()
        })
        .await;

        // A server that does not let us in says so, and is not asked again and again.
        docker(&["kill", &server.0]);
        let cron = world.act(on_server("true")).await.id;
        let run = world.run_on_server_now(&cron).await;
        assert!(run.message.unwrap().contains("Podnest cannot get from its container"));
    });
}

#[test]
fn only_the_newest_runs_are_kept() {
    run(both(|db| async move {
        let world = World::on(db.clone()).await;
        let app = world.app("shop").await;
        let cron = world.cron(&app.id, hourly("true")).await;
        for _ in 0..104 {
            world.go_to(&cron, 2 * HOUR).await;
            start_due(&world.engine).await.unwrap();
        }
        let first = world.runs(&cron).await.remove(0).id;
        world.run_now(&cron).await;
        let all = world.runs(&cron).await;
        assert_eq!((all.len(), all[0].id > first), (100, true));
        for _ in 0..100 {
            world.go_to(&cron, 2 * HOUR).await;
            start_due(&world.engine).await.unwrap();
        }
        let left = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(format!("cron:{cron}")))
            .count(db.read())
            .await
            .unwrap();
        assert_eq!(left, 0, "their jobs go with them");
    }));
}

#[test]
fn a_job_that_fails_is_told_once_and_again_when_it_works() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        app.env("API_KEY", "hunter2-hunter2").await;
        deploy(&app).await;
        // Whoever hears only about this app hears about its jobs too.
        world.hears_only_about(&app.id).await;
        let spec = CronSpec { name: "Send invoices".into(), ..hourly("echo key $API_KEY; exit 3") };
        let cron = world.cron(&app.id, spec).await;

        world.due(&cron, Duration::ZERO).await;
        let told = world.told().await;
        let [notice] = &*told else { panic!("{told:?}") };
        assert_eq!((&notice["event"], &notice["level"]), (&"cron.failed".into(), &"error".into()));
        assert_eq!(notice["title"], "The job \"Send invoices\" of shop failed");
        let text = notice["text"].as_str().unwrap();
        assert!(text.starts_with("The command ended with code 3."), "{text}");
        let all = notice.to_string();
        assert!(!all.contains("hunter2") && !all.contains("key ") && !all.contains("API_KEY"));
        let open = world.alerts().await.remove(0);
        assert_eq!(open.rule, format!("cron.failed:{cron}"));
        assert_eq!((open.service_id.as_ref(), open.state), (Some(&app.id), AlertState::Open));

        world.due(&cron, Duration::ZERO).await;
        assert_eq!(world.events().await, ["cron.failed"]);

        world.change(&cron, |change| change.command = Some("true".into())).await;
        world.due(&cron, Duration::ZERO).await;
        world.due(&cron, Duration::ZERO).await;
        let told = world.told().await;
        assert_eq!(world.events().await, ["cron.failed", "cron.recovered"]);
        assert_eq!(told[1]["title"], "The job \"Send invoices\" of shop works again");
        assert_eq!(told[1]["level"], "success");
        let all = world.alerts().await;
        assert_eq!((all.len(), all[0].state), (1, AlertState::Closed));
        assert!(all[0].closed_at.is_some());
    }));
}

#[test]
fn a_job_that_fails_now_and_then_sends_no_flood() {
    run(async {
        let world = World::new().await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        deploy(&app).await;
        let command = "n=$(cat /tmp/n || echo 1); echo $((n + 1)) > /tmp/n; exit $((n % 2))";
        let cron = world.cron(&app.id, CronSpec::new("Job", "* * * * *", command)).await;
        for _ in 0..12 {
            world.due(&cron, Duration::ZERO).await;
        }
        let states: Vec<_> = world.runs(&cron).await.iter().map(|run| run.state).collect();
        assert_eq!(states, [CronState::Failed, CronState::Done].repeat(6));
        // The third stays open, because the one before ended only a moment ago.
        assert_eq!(world.events().await, ["cron.failed", "cron.recovered", "cron.failed"]);

        // It is good again for real.
        world.change(&cron, |change| change.command = Some("true".into())).await;
        world.due(&cron, Duration::ZERO).await;
        assert_eq!(world.events().await.len(), 3);
        world.change(&cron, |change| change.schedule = Some("0 * * * *".into())).await;
        world.due(&cron, Duration::ZERO).await;
        world.due(&cron, Duration::ZERO).await;
        assert_eq!(world.events().await[3..], ["cron.recovered"]);
    });
}

#[test]
fn a_job_that_did_not_run_is_told() {
    run(async {
        let mut world = World::new().await;
        world.config.dashboard_domain = Some("podnest.test".into());
        world.restart_engine();
        world.wants_messages().await;
        let app = world.app("shop").await;
        let service = app.id.clone();
        let live = deploy(&app).await;
        let nightly = world.cron(&service, CronSpec::new("Night", "0 3 * * *", "true")).await;
        // Nobody needs to hear about one that comes again in a minute.
        let often = world.cron(&service, CronSpec::new("Often", "* * * * *", "true")).await;
        world.due(&nightly, HOUR).await;
        assert_eq!(world.runs(&often).await[0].state, CronState::Skipped);
        let told = world.told().await;
        let [notice] = &*told else { panic!("{told:?}") };
        assert_eq!(notice["title"], "The job \"Night\" of shop did not run");
        assert!(notice["text"].as_str().unwrap().contains("Podnest was not running"));
        let url = notice["url"].as_str().unwrap();
        assert!(url.starts_with("https://podnest.test/projects/"), "{url}");
        assert!(url.ends_with(&format!("/apps/{service}/scheduled-jobs")), "{url}");
        world.act(DeleteCron::new(often)).await;

        // The server goes off right after the run was saved.
        world.due(&nightly, Duration::ZERO).await;
        assert_eq!(world.events().await, ["cron.failed", "cron.recovered"]);
        world.go_to(&nightly, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        world.team.clock.advance(HOUR);
        world.finish().await;
        assert_eq!(world.events().await.len(), 3);
        world.act(DeleteCron::new(nightly)).await;

        let command = "echo x >> /tmp/ran; while ! [ -e /tmp/go ]; do sleep 0.2; done";
        let slow = world.cron(&service, hourly(command)).await;
        world.start_now(&slow, &live).await;
        world.go_to(&slow, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        // One time is nothing to hear about if it comes again within an hour.
        assert_eq!(world.events().await.len(), 3);
        world.go_to(&slow, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        let told = world.told().await;
        assert_eq!(told.len(), 4);
        assert_eq!(told[3]["title"], "The job \"Job\" of shop did not run");
        assert!(told[3]["text"].as_str().unwrap().contains("not done yet"));
        docker(&["exec", &live, "touch", "/tmp/go"]);
        world.finish().await;
    });
}

#[test]
fn a_job_that_is_cut_off_or_takes_too_long_is_told() {
    run(async {
        let mut world = World::new().await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        let service = app.id.clone();
        let live = deploy(&app).await;
        let long = CronSpec::new("Long", "0 3 * * *", "echo x >> /tmp/ran; sleep 300");
        let long = world.cron(&service, long).await;
        world.go_to(&long, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        world.work.look().await.unwrap();
        until("the start", || count(&live) == 1).await;
        world.work.kill();
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(3601));
        queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        world.finish().await;
        let told = world.told().await;
        assert_eq!(told.len(), 1);
        assert!(told[0]["text"].as_str().unwrap().contains("longer than 60 minutes"));

        let cut = CronSpec::new("Cut", "30 3 * * *", "echo x >> /tmp/ran; sleep 300");
        let cut = world.cron(&service, cut).await;
        world.go_to(&cut, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();
        world.work.look().await.unwrap();
        // The long one runs as well by then.
        until("the start", || count(&live) >= 2).await;
        docker(&["kill", &live]);
        world.finish().await;
        let told = world.told().await;
        let texts: Vec<_> = told.iter().map(|notice| notice["title"].as_str().unwrap()).collect();
        assert_eq!(texts, ["The job \"Long\" of shop failed", "The job \"Cut\" of shop failed"]);
        assert!(told[1]["text"].as_str().unwrap().contains("cut off"));
    });
}

#[test]
fn who_starts_a_job_by_hand_gets_no_message_about_a_failure() {
    run(async {
        let world = World::new().await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        deploy(&app).await;
        let cron = world.cron(&app.id, hourly("false")).await;
        assert_eq!(world.run_now(&cron).await.state, CronState::Failed);
        assert!(world.told().await.is_empty() && world.alerts().await.is_empty());

        // But if the team was told, a run by hand can show that it is good again.
        world.due(&cron, Duration::ZERO).await;
        world.change(&cron, |change| change.command = Some("true".into())).await;
        world.run_now(&cron).await;
        assert_eq!(world.events().await, ["cron.failed", "cron.recovered"]);
    });
}

#[test]
fn the_alert_ends_quietly_when_the_job_is_gone() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        // Nothing is deployed, so its jobs cannot run.
        let off = world.cron(&app.id, hourly("true")).await;
        let gone = world.cron(&app.id, hourly("true")).await;
        let stays = world.cron(&app.id, hourly("true")).await;
        world.due(&off, Duration::ZERO).await;
        assert_eq!(world.events().await, ["cron.failed"; 3]);
        world.change(&off, |change| change.enabled = Some(false)).await;
        world.act(DeleteCron::new(&gone)).await;
        start_due(&world.engine).await.unwrap();
        let open: Vec<_> = world
            .alerts()
            .await
            .into_iter()
            .filter(|alert| alert.state == AlertState::Open)
            .map(|alert| alert.rule)
            .collect();
        assert_eq!(open, [format!("cron.failed:{stays}")]);
        assert_eq!(world.events().await.len(), 3);

        // Switched on again, it is news again.
        world.change(&off, |change| change.enabled = Some(true)).await;
        world.due(&off, Duration::ZERO).await;
        assert_eq!(world.events().await.len(), 4);
    }));
}

#[test]
fn a_job_on_a_server_is_told_to_the_first_team() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        let spec = CronSpec::new("Tidy", "0 3 * * *", "true");
        let cron = world.act(CreateServerCron::new(LOCAL_SERVER, spec)).await.id;
        // Too late, so nothing runs on this machine.
        world.due(&cron, HOUR).await;
        let told = world.told().await;
        let [notice] = &*told else { panic!("{told:?}") };
        let title = notice["title"].as_str().unwrap();
        assert!(title.starts_with("The job \"Tidy\" on ") && title.ends_with(" did not run"));
        let alert = world.alerts().await.remove(0);
        assert_eq!(alert.team_id, world.team.id);
        assert_eq!((alert.service_id, alert.server_id.as_deref()), (None, Some(LOCAL_SERVER)));
    }));
}

#[test]
fn a_job_that_never_starts_in_time_is_told() {
    run(async {
        let world = World::new().await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        deploy(&app).await;
        let cron = world.cron(&app.id, hourly("true")).await;
        let late = async || {
            world.go_to(&cron, Duration::ZERO).await;
            start_due(&world.engine).await.unwrap();
            // The server has no place for it for five minutes.
            world.team.clock.advance(Duration::from_secs(300));
            world.finish().await;
            assert_eq!(world.last(&cron).await.state, CronState::Skipped);
        };
        // Every second time is no trouble. This is what a job does that takes a bit too long.
        for _ in 0..2 {
            late().await;
            world.due(&cron, Duration::ZERO).await;
        }
        assert!(world.told().await.is_empty());

        for _ in 0..3 {
            late().await;
        }
        let told = world.told().await;
        let [notice] = &*told else { panic!("{told:?}") };
        assert_eq!(notice["title"], "The job \"Job\" of shop did not run");
        assert!(notice["text"].as_str().unwrap().contains("could not start it in time"));
    });
}

#[test]
fn what_another_team_was_told_does_not_count() {
    run(async {
        let world = World::new().await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        deploy(&app).await;
        let cron = world.cron(&app.id, hourly("false")).await;
        world.due(&cron, Duration::ZERO).await;
        world.go_to(&cron, Duration::ZERO).await;
        start_due(&world.engine).await.unwrap();

        // As if the project came from another team just now.
        let other = Team::add(&world.cx, "other").await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let mut alert = world.alerts().await.remove(0).into_active_model();
        alert.team_id = Set(other.id.clone());
        alert.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.finish().await;
        assert_eq!(world.events().await, ["cron.failed"; 2]);

        // The alert of the other team ends, and it hears nothing.
        start_due(&world.engine).await.unwrap();
        let open: Vec<_> = world.alerts().await;
        let open = open.iter().filter(|alert| alert.state == AlertState::Open);
        assert_eq!(open.map(|alert| &alert.team_id).collect::<Vec<_>>(), [&world.team.id]);
        assert_eq!(world.events().await.len(), 2);
    });
}
