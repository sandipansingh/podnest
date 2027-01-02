//! What `podnest doctor` finds and fixes in Docker and Caddy. These tests need Docker.

mod world;

use std::time::Duration;

use podnest_actions::areas::doctor::{Fix, FixProblem};
use podnest_core::new_id;
use podnest_db::{
    entities::{deploys, jobs, services},
    kinds::{DeployState, JobState},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
};
use podnest_engine::doctor::{Finding, fix, free_space, look};
use serde_json::Value;
use world::{App, World, docker, run, runs};

async fn finding(world: &World, name: &str) -> Finding {
    let mut found = look(&world.engine).await.unwrap();
    found.retain(|finding| finding.name == name);
    assert_eq!(found.len(), 1, "{name}");
    found.remove(0)
}

async fn comes_back(app: &App<'_>, text: &str) {
    for _ in 0..100 {
        if app.visit("/").await == (200, text.into()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{:?}", app.visit("/").await);
}

/// What the dashboard and the command line are told.
fn written(world: &World) -> Value {
    let file = world.config.engine_socket.with_file_name("doctor.json");
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

#[test]
fn a_stopped_caddy_starts_again() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        assert!(finding(&world, "caddy").await.ok);

        docker(&["stop", "-t", "0", &world.caddy()]);
        let stopped = finding(&world, "caddy").await;
        assert!(!stopped.ok && stopped.can_fix, "{stopped:?}");

        // The whole way: the action, the job, and what is written for `web`.
        world.act(FixProblem { name: "caddy".into() }).await;
        world.finish().await;
        let job = jobs::Entity::find().all(world.cx.db.read()).await.unwrap();
        let job = job.iter().find(|job| job.payload.0["name"] == "caddy").unwrap();
        assert_eq!((job.state, job.error.as_deref()), (JobState::Done, None));
        assert_eq!(runs(&world.caddy()), Some(true));
        assert!(finding(&world, "caddy").await.ok);
        assert_eq!(written(&world)["findings"][0]["ok"], true);
        comes_back(&app, "one").await;
    });
}

#[test]
fn a_caddy_that_forgot_the_addresses_gets_them_again() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        world.caddy_forgets().await;
        let empty = finding(&world, "caddy").await;
        assert!(!empty.ok && empty.can_fix, "{empty:?}");
        fix(&world.engine, Fix::Caddy).await.unwrap();
        assert!(finding(&world, "caddy").await.ok);
        comes_back(&app, "one").await;
    });
}

#[test]
fn a_caddy_that_is_gone_is_left_to_the_person() {
    run(async {
        let world = World::new().await;
        docker(&["rm", "-f", &world.caddy()]);
        let gone = finding(&world, "caddy").await;
        assert!(!gone.ok && !gone.can_fix && gone.fix.is_some(), "{gone:?}");
        let error = fix(&world.engine, Fix::Caddy).await.unwrap_err();
        assert_eq!(error.code(), "conflict", "{error}");
    });
}

#[test]
fn a_missing_network_is_made_again_without_a_restart() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        assert!(finding(&world, "networks").await.ok);
        assert!(finding(&world, "network_room").await.ok);

        let network = format!("podnest-{}", world.environment);
        let started = docker(&["inspect", "-f", "{{.State.StartedAt}}", &live]);
        for container in [&world.caddy(), &live] {
            docker(&["network", "disconnect", "-f", &network, container]);
        }
        docker(&["network", "rm", &network]);
        let missing = finding(&world, "networks").await;
        assert!(!missing.ok && missing.can_fix, "{missing:?}");

        fix(&world.engine, Fix::Networks).await.unwrap();
        assert!(finding(&world, "networks").await.ok);
        assert_eq!(docker(&["inspect", "-f", "{{.State.StartedAt}}", &live]), started);
        comes_back(&app, "one").await;
        // Other apps of the environment find it by its short name.
        let format = "{{range .NetworkSettings.Networks}}{{.Aliases}}{{end}}";
        assert!(docker(&["inspect", "-f", format, &live]).contains("shop"));
    });
}

#[test]
fn a_database_outside_its_network_is_left_to_the_person() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        let database = world.database("main").await;
        let network = format!("podnest-{}", world.environment);
        let name = format!("{database}-db");
        let label = |name: &str, value: &str| format!("dev.podnest.{name}={value}");
        docker(&[
            "run",
            "-d",
            "--name",
            &name,
            "--network",
            &network,
            "--label",
            &label("managed", "true"),
            "--label",
            &label("environment", &world.environment),
            "--label",
            &label("service", &database),
            "busybox:1.37",
            "sleep",
            "600",
        ]);
        assert!(finding(&world, "databases").await.ok);

        docker(&["network", "disconnect", "-f", &network, &name]);
        // The apps are fine, and a fix for them must not hide that the database is not.
        assert!(finding(&world, "networks").await.ok);
        fix(&world.engine, Fix::Networks).await.unwrap();
        let lost = finding(&world, "databases").await;
        assert!(!lost.ok && !lost.can_fix, "{lost:?}");
        let by_hand = format!("docker network connect {network} {name}");
        assert!(lost.fix.unwrap().contains(&by_hand));

        docker(&["network", "connect", &network, &name]);
        assert!(finding(&world, "databases").await.ok);
    });
}

#[test]
fn only_what_nobody_needs_is_deleted() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let old = app.deploy().await;
        app.push_text("two");
        let live = app.deploy().await;
        app.push_text("three");
        let failed = app.deploy().await;
        // As if engine was killed before it could clean up.
        world.set_live(&app.id, &live.id).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let mut row = failed.clone().into_active_model();
        row.state = Set(DeployState::Failed);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        docker(&["rm", "-f", &failed.id]);

        let image = |deploy: &deploys::Model| format!("podnest-app/{}:{}", app.id, deploy.id);
        // An older copy of the database would not know this one, and somebody else made the other.
        let unknown = format!("podnest-app/{}:{}", app.id, new_id("dep"));
        let foreign = format!("podnest-test/{}:{}", app.id, failed.id);
        for name in [&unknown, &foreign] {
            docker(&["tag", &image(&live), name]);
        }
        let there = |name: &str| !docker(&["images", "-q", name]).is_empty();
        let cache =
            || docker(&["exec", world.buildkit(), "buildctl", "du", "--format", "{{len .}}"]);
        // Nothing uses them now, but data is never cleaned up. Other tests remove theirs meanwhile.
        let volumes = [
            docker(&["volume", "create", &format!("podnest-test-{}", app.id)]),
            docker(&["volume", "create"]),
        ];
        assert_ne!(cache(), "0");

        free_space(&world.engine).await.unwrap();

        assert!(!there(&image(&failed)));
        for kept in [&image(&old), &image(&live), &unknown, &foreign] {
            assert!(there(kept), "{kept}");
        }
        assert_eq!(cache(), "0");
        assert_eq!(runs(&live.id), Some(true));
        for volume in &volumes {
            docker(&["volume", "rm", volume]);
        }
        for name in [&unknown, &foreign] {
            docker(&["rmi", name]);
        }
        // Builds still work, and a cache that does not exist is no problem.
        app.push_text("four");
        assert_eq!(app.deploy().await.state, DeployState::Ready);
    });
}

#[test]
fn what_an_older_copy_of_the_database_does_not_know_is_named() {
    run(async {
        let world = World::new().await;
        let (old, new) = (world.app("old").await, world.app("new").await);
        for app in [&old, &new] {
            app.push_text("here");
            app.deploy().await;
        }
        let container = new.live().await.unwrap();
        let fine = finding(&world, "unknown_containers").await;
        assert!(fine.ok, "{fine:?}");

        let tx = world.cx.db.begin_write().await.unwrap();
        services::Entity::delete_by_id(&new.id).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        for stop in [false, true] {
            if stop {
                docker(&["stop", "-t", "0", &container]);
            }
            let found = finding(&world, "unknown_containers").await;
            assert!(!found.ok && !found.can_fix, "{found:?}");
            assert!(found.message.ends_with(": 1."), "{found:?}");
            let fix = found.fix.unwrap();
            assert!(fix.contains(&format!("docker rm -f {container}\"")), "{fix}");
        }
        // Looking removes nothing.
        assert_eq!(runs(&container), Some(false));
        docker(&["rm", "-f", &container]);
        assert!(finding(&world, "unknown_containers").await.ok);
    });
}
