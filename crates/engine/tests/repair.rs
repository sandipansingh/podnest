//! Repair makes Docker and Caddy match the database again. These tests need Docker.

mod world;

use std::time::Duration;

use podnest_actions::areas::{
    deploys::set_stopped,
    services::{DeleteService, RestoreService},
};
use podnest_db::{
    entities::{deploys, jobs, services},
    kinds::{DeployState, JobState},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, sea_query::Expr},
};
use podnest_engine::repair::repair;
use world::{World, docker, run, runs};

#[test]
fn a_deleted_container_comes_back() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        for broken in [&["rm", "-f"][..], &["stop", "-t", "0"]] {
            docker(&[broken, &[&live]].concat());
            assert_eq!(app.visit("/").await.0, 502);
            let report = repair(&world.engine).await.unwrap();
            assert_eq!(report.started, std::slice::from_ref(&live));
            for _ in 0..50 {
                if app.visit("/").await.0 == 200 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert_eq!(app.visit("/").await, (200, "one".into()));
        }
        // Nothing to do is nothing done.
        assert_eq!(repair(&world.engine).await.unwrap(), Default::default());
    });
}

/// The repair waits for the database between its look and the start. Exactly then, a person stops
/// the app, whose job finds nothing that runs.
#[test]
fn an_app_that_is_stopped_while_it_is_repaired_does_not_run() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        docker(&["rm", "-f", &live]);
        let tx = world.cx.db.begin_write().await.unwrap();
        let person = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            set_stopped(&tx, &app.id, true).await.unwrap();
            tx.commit().await.unwrap();
        };
        let (report, ()) = tokio::join!(repair(&world.engine), person);
        assert_eq!(report.unwrap(), Default::default());
        // It was there for a moment, or this test did not hit the gap.
        assert_eq!(runs(&live), Some(false));
    });
}

#[test]
fn an_interrupted_switch_is_finished() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let one = app.deploy().await.id;
        app.push_text("two");
        let two = app.deploy().await.id;
        // Saved, but Caddy was never told.
        let row = services::Entity::find_by_id(&app.id).one(world.cx.db.read()).await.unwrap();
        let mut row = row.unwrap().into_active_model();
        row.live_deploy_id = Set(Some(one.clone()));
        let tx = world.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(app.visit("/").await.1, "two");

        repair(&world.engine).await.unwrap();
        assert_eq!(app.visit("/").await.1, "one");
        // The other one sleeps, but only after its requests are done.
        world.finish().await;
        assert_eq!((runs(&one), runs(&two)), (Some(true), Some(true)));
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!((runs(&one), runs(&two)), (Some(true), Some(false)));
    });
}

#[test]
fn a_service_in_the_bin_stops_and_comes_back() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        world.act(DeleteService { id: app.id.clone() }).await;
        // It stops the app, but nothing was broken.
        assert_eq!(repair(&world.engine).await.unwrap(), Default::default());
        world.finish().await;
        assert_ne!(runs(&live), Some(true));
        assert!(app.visit_error().await);

        world.act(RestoreService { id: app.id.clone() }).await;
        world.finish().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(app.visit("/").await, (200, "one".into()));
    });
}

#[test]
fn an_undo_while_the_app_still_stops_brings_it_back_at_once() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        // As the first process, httpd ignores the signal to stop.
        app.push_text("one");
        let live = app.deploy().await.id;
        world.act(DeleteService { id: app.id.clone() }).await;
        let undo = async {
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert_eq!(runs(&live), Some(true), "it stopped too soon for this test");
            world.act(RestoreService { id: app.id.clone() }).await;
        };
        tokio::join!(world.finish(), undo);
        world.finish().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(app.visit("/").await, (200, "one".into()));
    });
}

#[test]
fn what_nobody_finishes_fails() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let id = app.queue().await;
        // The job was interrupted twice, so the queue gave it up.
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::update_many()
            .col_expr(jobs::Column::State, Expr::value(JobState::Failed))
            .exec(&*tx)
            .await
            .unwrap();
        deploys::Entity::update_many()
            .col_expr(deploys::Column::State, Expr::value(DeployState::Building))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        world.wants_messages().await;
        repair(&world.engine).await.unwrap();
        let deploy = world.deploy(&id).await;
        assert_eq!(deploy.state, DeployState::Failed);
        assert!(deploy.reason.unwrap().contains("interrupted"));
        repair(&world.engine).await.unwrap();
        assert_eq!(world.told_of_failures().await.len(), 1);
    });
}
