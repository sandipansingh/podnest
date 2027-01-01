//! The command that runs before a deploy goes live. These need Docker.

mod world;

use std::{collections::HashSet, sync::Mutex, time::Duration};

use podnest_actions::areas::deploys::{CancelDeploy, ResumeDeploys, Rollback};
use podnest_core::Error;
use podnest_db::{kinds::DeployState, testing::both};
use podnest_engine::{compose, deploy::BeforeCommand, repair::repair};
use serde_json::json;
use tokio::time::{sleep, timeout};
use world::{World, run, runs};

const COMMAND: &str = "before_live_command";

static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Services whose copy fails.
static BROKEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
/// Deploys whose copy takes a while.
static SLOW: Mutex<Option<HashSet<String>>> = Mutex::new(None);

inventory::submit! {
    BeforeCommand {
        name: "test",
        run: |_, deploy, _| Box::pin(async move {
            CALLS.lock().unwrap().push(deploy.id.clone());
            // A copy is a job, and can wait behind a backup of the app itself, which wants this lock.
            let lock = timeout(Duration::from_secs(5), compose::lock(&deploy.service_id)).await;
            lock.map(drop).map_err(|_| Error::conflict("The deploy holds the lock."))?;
            let slow = SLOW.lock().unwrap().as_mut().is_some_and(|slow| slow.remove(&deploy.id));
            if slow {
                sleep(Duration::from_secs(6)).await;
            }
            let broken = BROKEN.lock().unwrap();
            if broken.as_ref().is_some_and(|broken| broken.contains(&deploy.service_id)) {
                return Err(Error::conflict("The copy failed."));
            }
            Ok(Some("A copy was saved.".to_owned()))
        }),
    }
}

fn calls(deploy_id: &str) -> usize {
    CALLS.lock().unwrap().iter().filter(|id| *id == deploy_id).count()
}

/// Whether the command of a service runs. `None` if there is no container for it.
fn container(service_id: &str) -> Option<bool> {
    runs(&format!("{service_id}-before"))
}

#[test]
fn it_runs_once_before_visitors_move() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(calls(&one.id), 0, "there is no command");

        // It has the env vars and the network of the app, and the old version is still there.
        app.env("COLOR", "very-secret-blue").await;
        let command = "echo \"${#COLOR} letters, port $PORT, $COLOR\"; wget -qO- http://shop:8080/";
        app.set(COMMAND, json!(command)).await;
        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(app.visit("/").await.1, "version two");
        let log = world.log(&two.id).await;
        let all = log.join("\n");
        let at = |text: &str| log.iter().position(|line| line.contains(text)).expect(&all);
        assert!(at("A copy was saved.") < at("16 letters, port 8080, "), "{all}");
        assert!(at("version one") < at("This version is live"), "{all}");
        assert!(!all.contains("very-secret-blue"), "{all}");
        assert_eq!((calls(&two.id), container(&app.id)), (1, None));

        // Going back does not run it.
        app.push_text("version three");
        app.deploy().await;
        world.act(Rollback { deploy_id: two.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await.1, "version two");
        assert_eq!((calls(&two.id), world.log(&two.id).await.len()), (1, log.len()));
    }));
}

#[test]
fn the_old_version_stays_when_it_fails() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        app.push_text("version two");

        app.set(COMMAND, json!("echo looking; echo no such table >&2; exit 3")).await;
        let two = app.deploy().await;
        let reason = two.reason.unwrap_or_default();
        assert_eq!(two.state, DeployState::Failed);
        assert!(reason.contains("exit code 3") && reason.contains("no such table"), "{reason}");
        assert!(world.log(&two.id).await.contains(&"looking".to_owned()));
        assert_eq!((runs(&two.id), container(&app.id)), (None, None));
        assert_eq!(app.live().await, Some(one.id.clone()));
        assert_eq!(app.visit("/").await.1, "version one");

        // Without its copy, the command does not run.
        app.set(COMMAND, json!("echo looking")).await;
        BROKEN.lock().unwrap().get_or_insert_default().insert(app.id.clone());
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Failed);
        assert_eq!(three.reason.as_deref(), Some("The copy failed."));
        assert!(!world.log(&three.id).await.contains(&"looking".to_owned()));
        assert_eq!(app.live().await, Some(one.id));
    });
}

/// Waits until the command of a deploy has written this.
async fn wait_for(world: &World, deploy_id: &str, text: &str) {
    for _ in 0..600 {
        if world.log(deploy_id).await.iter().any(|line| line.contains(text)) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{:?}", world.log(deploy_id).await);
}

#[test]
fn a_crash_of_engine_does_not_run_it_twice() {
    run(async {
        // It ends while engine is away, or only after engine is back.
        for seconds in [2, 12] {
            let mut world = World::new().await;
            let (id, app_id);
            {
                let app = world.app("shop").await;
                app.push_text("version one");
                let command = format!("echo run by $(hostname); sleep {seconds}; echo all moved");
                app.set(COMMAND, json!(command)).await;
                id = app.queue().await;
                app_id = app.id.clone();
                world.work.look().await.unwrap();
                wait_for(&world, &id, "run by").await;
                world.work.kill();
                sleep(Duration::from_secs(3)).await;
            }
            world.restart_engine();
            world.team.clock.advance(Duration::from_secs(31));
            let server = podnest_actions::LOCAL_SERVER;
            podnest_db::queue::recover(&world.cx.db, &*world.cx.clock, server).await.unwrap();
            world.finish().await;

            let deploy = world.deploy(&id).await;
            assert_eq!(
                (deploy.state, deploy.tries),
                (DeployState::Ready, 2),
                "{:?}",
                deploy.reason
            );
            let log = world.log(&id).await;
            let by: HashSet<_> = log.iter().filter(|line| line.contains("run by")).collect();
            assert_eq!(by.len(), 1, "{log:?}");
            assert!(log.iter().any(|line| line.contains("not started again")), "{log:?}");
            assert!(log.iter().any(|line| line == "all moved"), "{log:?}");
            assert_eq!((calls(&id), container(&app_id)), (1, None));
        }
    });
}

#[test]
fn it_ends_when_the_deploy_is_stopped() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let command = "trap 'echo cleaned; exit 1' TERM; echo begun; sleep 100 & wait";
        app.set(COMMAND, json!(command)).await;
        let id = app.queue().await;
        world.work.look().await.unwrap();
        wait_for(&world, &id, "begun").await;
        assert_eq!(container(&app.id), Some(true));

        // Another deploy starts before engine has noticed.
        world.act(CancelDeploy { id: id.clone() }).await;
        app.set(COMMAND, json!("echo quick")).await;
        let next = app.deploy().await;
        assert_eq!(next.state, DeployState::Ready, "{:?}", next.reason);
        assert_eq!(container(&app.id), None, "two commands could run at once");
        assert_eq!(world.deploy(&id).await.state, DeployState::Canceled);
    });
}

/// After going back, the old version is live for a while. A push must not change its database.
#[test]
fn it_is_stopped_at_the_limit_of_its_app() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        app.push_text("version two");
        app.set(COMMAND, json!("echo looking; sleep 600")).await;
        app.set("before_live_minutes", json!(1)).await;
        let two = app.deploy().await;
        let reason = two.reason.unwrap_or_default();
        assert_eq!(two.state, DeployState::Failed);
        assert!(reason.contains("within its limit of 1 minute,"), "{reason}");
        assert_eq!((container(&app.id), app.live().await), (None, Some(one.id)));
    });
}

#[test]
fn it_does_not_run_while_deploys_are_paused() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        app.push_text("version two");
        app.deploy().await;
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;

        app.set(COMMAND, json!("echo looking")).await;
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Failed);
        assert!(three.reason.unwrap().contains("Resume automatic deploys"));
        assert_eq!(calls(&three.id), 0);
        assert!(!world.log(&three.id).await.contains(&"looking".to_owned()));

        world.act(ResumeDeploys { service_id: app.id.clone(), publish_newest: false }).await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);
    });
}

#[test]
fn a_stopped_deploy_does_not_start_it_later() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        app.set(COMMAND, json!("echo begun; sleep 8")).await;
        let old = app.queue().await;
        SLOW.lock().unwrap().get_or_insert_default().insert(old.clone());
        world.work.look().await.unwrap();
        while calls(&old) == 0 {
            sleep(Duration::from_millis(50)).await;
        }
        world.act(CancelDeploy { id: old.clone() }).await;
        let new = app.deploy().await;
        assert_eq!(new.state, DeployState::Ready, "{:?}", new.reason);
        let log = world.log(&old).await.join("\n");
        assert!(log.contains("A copy was saved.") && !log.contains("Running the command"), "{log}");
        assert_eq!(container(&app.id), None);
    });
}

#[test]
fn a_forgotten_one_is_ended() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        app.set(COMMAND, json!("echo begun; sleep 100")).await;
        let id = app.queue().await;
        world.work.look().await.unwrap();
        wait_for(&world, &id, "begun").await;
        repair(&world.engine).await.unwrap();
        assert_eq!(container(&app.id), Some(true), "it is still needed");

        // Engine is gone when the deploy ends.
        world.work.kill();
        world.act(CancelDeploy { id }).await;
        repair(&world.engine).await.unwrap();
        assert_eq!(container(&app.id), None);
    });
}

#[test]
fn a_secret_at_the_end_of_a_long_line_is_hidden() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        app.env("KEY", "hunter2-and-much-more").await;
        app.set(COMMAND, json!("printf '%0490d%s\\n' 0 $KEY; exit 1")).await;
        let deploy = app.deploy().await;
        let reason = deploy.reason.unwrap();
        assert!(reason.contains("0000") && !reason.contains("hunter"), "{reason}");
    });
}
