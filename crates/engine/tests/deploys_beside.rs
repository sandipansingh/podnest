//! Deploys of several apps at once on a server that builds one at a time. An app that does not
//! answer must not stop the others. They need Docker.

mod world;

use std::time::{Duration, Instant};

use podnest_actions::{
    LOCAL_SERVER, Outcome,
    areas::{
        compose::{CreateCompose, Stack},
        deploys::{CancelDeploy, CreateDeploy},
        projects::CreateProject,
        servers::UpdateServer,
        services::{ChangeService, CreateService},
    },
    run as act,
    testing::Team,
};
use podnest_db::{
    entities::{environments, jobs},
    kinds::{DeployState, JobState, ServiceKind},
    queue,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use serde_json::json;
use tokio::time::sleep;
use world::{World, docker, run};

const HANGS: &str = "FROM busybox:1.37\nCMD exec sleep 600\n";
const BUILD_HANGS: &str = "FROM busybox:1.37\nRUN sleep 654321\n";
const BUILD_IS_HUNGRY: &str = "FROM busybox:1.37\nRUN head -c 600m /dev/zero | tail\n";
const ANSWERS: &str =
    "FROM busybox:1.37\nRUN echo hello > /index.html\nCMD exec httpd -f -p $PORT -h /\n";

/// Works until these deploys are in these states, and returns the numbers of the others.
async fn until(world: &World, wanted: &[(&str, DeployState)]) {
    let start = Instant::now();
    loop {
        world.work.look().await.unwrap();
        let mut now = vec![];
        for (id, _) in wanted {
            let row = world.deploy(id).await;
            now.push((row.state, row.reason));
        }
        if now.iter().zip(wanted).all(|((state, _), (_, wanted))| state == wanted) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(90), "still {now:?}, wanted {wanted:?}");
        sleep(Duration::from_millis(100)).await;
    }
}

/// Changes what Podnest's own server gives to one build.
async fn limit(world: &World, memory_mb: Option<i64>, minutes: Option<i64>) {
    let id = LOCAL_SERVER.to_owned();
    let (build_memory_mb, build_minutes) = (Some(memory_mb), Some(minutes));
    world.act(UpdateServer { id, build_memory_mb, build_minutes, ..Default::default() }).await;
}

/// Gives a deploy that must not start the time to do it.
async fn stays_queued(world: &World, id: &str) {
    for _ in 0..20 {
        world.work.look().await.unwrap();
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(world.deploy(id).await.state, DeployState::Queued);
}

async fn environment_of(world: &World, team: &Team) -> String {
    let project = act(&world.cx, &team.owner, CreateProject::new(&team.id, "Theirs")).await;
    let Ok(Outcome::Done { value: project, .. }) = project else { panic!("no project") };
    let row = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(world.cx.db.read())
        .await;
    let id = row.unwrap().unwrap().id;
    world.more.lock().unwrap().push(id.clone());
    id
}

/// Asks for the first deploy of a new app and returns the app and the deploy.
async fn new_app(
    world: &World,
    team: &Team,
    environment: &str,
    name: &str,
    file: &str,
) -> (String, String) {
    let mut new = CreateService::new(environment, ServiceKind::App, name);
    new.dockerfile = Some(file.into());
    let Outcome::Done { value: app, .. } = act(&world.cx, &team.owner, new).await.unwrap() else {
        panic!("no app")
    };
    let mut change = ChangeService::new(&app.id);
    change.settings = [("health_timeout_seconds".to_owned(), json!(300))].into();
    act(&world.cx, &team.owner, change).await.unwrap();
    let deploy = deploy(world, team, &app.id).await;
    (app.id, deploy)
}

async fn deploy(world: &World, team: &Team, app: &str) -> String {
    world.remember_images(app);
    match act(&world.cx, &team.owner, CreateDeploy::new(app, None)).await.unwrap() {
        Outcome::Done { value, .. } => value.id,
        _ => panic!("no deploy"),
    }
}

#[test]
fn an_app_that_does_not_answer_does_not_hold_up_the_others() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let (team, env) = (&world.team, &world.environment);
        let (app, hangs) = new_app(&world, team, env, "hangs", HANGS).await;
        let (_, good) = new_app(&world, team, env, "good", ANSWERS).await;
        until(&world, &[(&hangs, DeployState::Checking), (&good, DeployState::Ready)]).await;
        let next = deploy(&world, team, &app).await;
        // One app still gets its versions one after the other.
        stays_queued(&world, &next).await;

        world.act(CancelDeploy { id: hangs.clone() }).await;
        until(&world, &[(&hangs, DeployState::Canceled), (&next, DeployState::Checking)]).await;
        // What was stopped leaves nothing behind that lets more than one build at once.
        world.act(CancelDeploy { id: next.clone() }).await;
        world.finish().await;
        // It learns with its next heartbeat that it was stopped.
        let start = Instant::now();
        while world.engine.checking() > 0 {
            assert!(start.elapsed() < Duration::from_secs(20));
            sleep(Duration::from_millis(100)).await;
        }
    }));
}

#[test]
fn a_build_that_never_ends_does_not_hold_up_the_others() {
    run(async {
        let world = World::new().await;
        limit(&world, Some(3000), Some(1)).await;
        let (team, env) = (&world.team, &world.environment);
        let (_, hangs) = new_app(&world, team, env, "hangs", BUILD_HANGS).await;
        let (_, good) = new_app(&world, team, env, "good", ANSWERS).await;
        until(&world, &[(&hangs, DeployState::Building), (&good, DeployState::Queued)]).await;
        until(&world, &[(&hangs, DeployState::Failed), (&good, DeployState::Ready)]).await;
        let reason = world.deploy(&hangs).await.reason.unwrap();
        assert!(reason.contains("not done after 1 minute, so it was stopped"), "{reason}");
        // Both had the memory that the server gives to a build.
        let memory = || docker(&["inspect", "-f", "{{.HostConfig.Memory}}", world.buildkit()]);
        assert_eq!(memory(), (3000_u64 << 20).to_string());
        // It also ended inside the builder, which would otherwise never sleep.
        let start = Instant::now();
        while docker(&["exec", world.buildkit(), "ps"]).contains("sleep 654321") {
            assert!(start.elapsed() < Duration::from_secs(20));
            sleep(Duration::from_millis(100)).await;
        }

        // Too little memory is explained with the names of what a person can change.
        limit(&world, Some(256), None).await;
        let (_, hungry) = new_app(&world, team, env, "hungry", BUILD_IS_HUNGRY).await;
        until(&world, &[(&hungry, DeployState::Failed)]).await;
        let reason = world.deploy(&hungry).await.reason.unwrap();
        let wanted = "limit of 256 MB. Raise \"Memory for a build\" in the settings of the server";
        assert!(reason.contains(wanted), "{reason}");
        world.finish().await;
    });
}

#[test]
fn a_long_command_after_going_live_does_not_hold_up_the_others() {
    // Its version is live already.
    a_long_command_holds_up_nobody("after_live_command", DeployState::Ready);
}

#[test]
fn a_long_command_before_going_live_does_not_hold_up_the_others() {
    a_long_command_holds_up_nobody("before_live_command", DeployState::Starting);
}

fn a_long_command_holds_up_nobody(setting: &'static str, state: DeployState) {
    run(async move {
        let world = World::new().await;
        let app = world.app("slow").await;
        app.push_text("slow");
        app.set(setting, json!("echo begun; sleep 600")).await;
        let slow = app.queue().await;
        let start = Instant::now();
        while !world.log(&slow).await.iter().any(|line| line.contains("Running the command")) {
            world.work.look().await.unwrap();
            assert!(start.elapsed() < Duration::from_secs(90));
            sleep(Duration::from_millis(100)).await;
        }
        let (_, good) = new_app(&world, &world.team, &world.environment, "good", ANSWERS).await;
        until(&world, &[(&slow, state), (&good, DeployState::Ready)]).await;
        if state == DeployState::Ready {
            // This fails if the command is over, so the other app did not wait for it.
            docker(&["exec", &slow, "killall", "sleep"]);
        } else {
            world.act(CancelDeploy { id: slow }).await;
        }
        world.finish().await;
    });
}

#[test]
fn one_team_cannot_take_all_places() {
    run(async {
        let world = World::new().await;
        let (team, env) = (&world.team, &world.environment);
        let mut hanging = vec![];
        for number in 1..=4 {
            let name = format!("hangs-{number}");
            hanging.push(new_app(&world, team, env, &name, HANGS).await.1);
        }
        let waits = [0, 1, 2].map(|at| (&*hanging[at], DeployState::Checking));
        until(&world, &waits).await;
        stays_queued(&world, &hanging[3]).await;

        let others = Team::add(&world.cx, "others").await;
        let theirs = environment_of(&world, &others).await;
        let (_, good) = new_app(&world, &others, &theirs, "good", ANSWERS).await;
        until(&world, &[(&good, DeployState::Ready)]).await;
        assert_eq!(world.deploy(&hanging[3]).await.state, DeployState::Queued);

        world.act(CancelDeploy { id: hanging[0].clone() }).await;
        until(&world, &[(&hanging[3], DeployState::Checking)]).await;
        for id in &hanging[1..] {
            world.act(CancelDeploy { id: id.clone() }).await;
        }
        world.finish().await;
    });
}

#[test]
fn after_a_crash_it_builds_again_and_then_lets_others_go_on() {
    run(async {
        let mut world = World::new().await;
        let env = world.environment.clone();
        let (_, hangs) = new_app(&world, &world.team, &env, "hangs", HANGS).await;
        until(&world, &[(&hangs, DeployState::Checking)]).await;
        world.restart_engine();
        assert_eq!(world.engine.checking(), 0);
        let (_, good) = new_app(&world, &world.team, &env, "good", ANSWERS).await;
        // Its job is still marked as running, and it may be building again.
        stays_queued(&world, &good).await;

        world.team.clock.advance(Duration::from_secs(31));
        queue::recover(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap();
        until(&world, &[(&good, DeployState::Ready), (&hangs, DeployState::Checking)]).await;
        let job = jobs::Entity::find()
            .filter(jobs::Column::State.eq(JobState::Running))
            .one(world.cx.db.read())
            .await;
        let job = job.unwrap().unwrap();
        assert_eq!((job.payload.0["deploy_id"].as_str(), job.tries), (Some(&*hangs), 2));
        world.act(CancelDeploy { id: hangs.clone() }).await;
        world.finish().await;
    });
}

#[test]
fn a_project_that_does_not_answer_does_not_hold_up_the_others() {
    run(async {
        let world = World::new().await;
        let (team, env) = (&world.team, &world.environment);
        let file = "services:\n  web:\n    image: busybox:1.37\n    init: true\n    \
                    command: sleep 600\n    healthcheck: { test: [CMD, \"false\"], interval: 1s }\n";
        let stack = Stack::new(file);
        let project = world.act(CreateCompose::new(env, "stack", stack)).await.id;
        let hangs = deploy(&world, team, &project).await;
        let (_, good) = new_app(&world, team, env, "good", ANSWERS).await;
        until(&world, &[(&hangs, DeployState::Checking), (&good, DeployState::Ready)]).await;
        world.act(CancelDeploy { id: hangs.clone() }).await;
        world.finish().await;
    });
}
