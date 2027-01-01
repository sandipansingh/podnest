//! Going back by itself when visitors get errors: real apps, and once also real visitors.

mod world;

use std::time::{Duration, Instant};

use podnest_actions::areas::{
    deploys::{StartApp, StopApp, UndoDeploy},
    request_logs::SetRequestLogs,
};
use podnest_db::{
    entities::{audit_events, deploys},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use podnest_engine::deploy::undo::watch;
use serde_json::{Value, json};
use tokio::time::sleep;
use world::{App, World, docker, run};

/// A shop whose first page always works. Whether one can buy something depends on `status`.
async fn push(app: &App<'_>, status: &str) -> deploys::Model {
    let file = format!("{}RUN chmod +x /app/www/cgi-bin/buy\n", world::SITE);
    let buy = format!("#!/bin/sh\nprintf 'Status: {status}\\r\\n\\r\\n'\n");
    app.push(&[("Dockerfile", &file), ("www/index.html", "shop"), ("www/cgi-bin/buy", &buy)]);
    app.deploy().await
}

async fn log_requests(world: &World, app: &App<'_>, on: bool) {
    world.act(SetRequestLogs { service_id: app.id.clone(), on }).await;
    world.finish().await;
}

#[test]
fn an_app_goes_back_when_its_visitors_get_errors() {
    run(async {
        let world = World::new().await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        world.hears_only_about(&app.id).await;
        app.set("undo_on_errors", json!(true)).await;
        let good = push(&app, "200 OK").await;
        let log = world.log(&good.id).await.join("\n");
        assert!(log.contains("because the request log of this app is off"), "{log}");
        log_requests(&world, &app, true).await;
        for _ in 0..40 {
            assert_eq!(app.visit("/cgi-bin/buy").await.0, 200);
        }
        world.catch_up();

        let bad = push(&app, "500 Broken").await;
        assert_eq!(app.live().await.as_ref(), Some(&bad.id), "{:?}", bad.reason);
        let log = world.log(&bad.id).await.join("\n");
        assert!(log.contains("the version before goes live again"), "{log}");
        let start = Instant::now();
        while app.live().await.as_ref() == Some(&bad.id) {
            assert!(start.elapsed() < Duration::from_secs(150), "still live");
            for path in ["/", "/cgi-bin/buy", "/cgi-bin/buy"] {
                app.visit(path).await;
            }
            world.catch_up();
            world.work.look().await.unwrap();
            sleep(Duration::from_secs(2)).await;
        }
        world.finish().await;

        assert_eq!(app.live().await.as_ref(), Some(&good.id));
        assert_eq!(app.visit("/cgi-bin/buy").await.0, 200);
        let reason = world.deploy(&bad.id).await.reason.unwrap();
        assert!(reason.contains("went back to deploy #1"), "{reason}");
        assert!(world.log(&bad.id).await.contains(&reason));
        let told = world.told_of("deploy.undone").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["title"], "shop went back by itself");
        assert_eq!(told[0]["text"], *reason);
        let events = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("deploys.undo"))
            .all(world.cx.db.read())
            .await
            .unwrap();
        assert_eq!(events.len(), 1);

        // The version that is back is not watched again, and the repair goes live as usual.
        world.requests(&good, 100).await;
        watch(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(world.deploy(&good.id).await.reason, None);
        let repaired = push(&app, "200 OK, really").await;
        assert_eq!(app.live().await, Some(repaired.id));
    });
}

#[test]
fn the_new_version_stays_when_going_back_is_off_or_not_safe() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        let app = world.app("shop").await;
        let set = async |name: &str, value: Value| app.set(name, value).await;
        // What the team was told about `row`, after a look at its visitors.
        let look = async |row: &deploys::Model| {
            watch(&world.engine).await.unwrap();
            world.finish().await;
            assert_eq!(app.live().await.as_ref(), Some(&row.id));
            world.deploy(&row.id).await.reason
        };
        let minutes = async |count: u64| {
            world.team.clock.advance(Duration::from_secs(60 * count));
        };

        let first = push(&app, "200 OK").await;
        minutes(1).await;
        world.requests(&first, 0).await;
        set("before_live_command", json!("true")).await;
        let second = push(&app, "500 Broken").await;
        minutes(1).await;
        world.requests(&second, 50).await;
        // Off by default. And without the app's own request log, nobody agreed to look at it.
        assert_eq!(look(&second).await, None);
        set("undo_on_errors", json!(true)).await;
        assert_eq!(look(&second).await, None);
        log_requests(&world, &app, true).await;
        let reason = look(&second).await.unwrap();
        assert!(reason.contains("its command before going live"), "{reason}");
        assert!(reason.starts_with("50 of 100 requests"), "{reason}");
        // Only once.
        assert_eq!(look(&second).await, Some(reason.clone()));
        let told = world.told_of("deploy.errors").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["text"], *reason);

        // The same number of errors as before.
        set("before_live_command", Value::Null).await;
        let third = push(&app, "500 Still broken").await;
        minutes(1).await;
        world.requests(&third, 50).await;
        assert_eq!(look(&third).await, None);

        // Another version went live before the job got its turn.
        let action = UndoDeploy {
            deploy_id: third.id.clone(),
            back_to: second.id.clone(),
            why: "Errors.".into(),
        };
        world.act(action).await;
        world.set_live(&app.id, &first.id).await;
        world.finish().await;
        assert_eq!(app.live().await.as_ref(), Some(&first.id));
        world.set_live(&app.id, &third.id).await;
        assert_eq!(world.deploy(&third.id).await.reason, None);

        // The version before does not work any more.
        minutes(1).await;
        world.requests(&third, 0).await;
        minutes(61).await;
        world.requests(&third, 0).await;
        let fourth = push(&app, "500 Broken again").await;
        docker(&["rm", "-f", &third.id]);
        docker(&["rmi", "-f", third.image.as_ref().unwrap()]);
        minutes(1).await;
        world.requests(&fourth, 50).await;
        let reason = look(&fourth).await.unwrap();
        assert!(reason.contains("could not start again"), "{reason}");
        assert_eq!(app.visit("/").await.0, 200);

        // A stopped app has no visitors to protect.
        minutes(61).await;
        world.requests(&fourth, 0).await;
        let fifth = push(&app, "500 Broken for good").await;
        minutes(1).await;
        world.requests(&fifth, 50).await;
        world.act(StopApp { id: app.id.clone() }).await;
        assert_eq!(look(&fifth).await, None);
        assert_eq!(world.told_of("deploy.undone").await.len(), 0);

        // The first try came at a bad moment and did nothing, so there is a second one.
        world.act(StartApp { id: app.id.clone() }).await;
        let action = UndoDeploy {
            deploy_id: fifth.id.clone(),
            back_to: fourth.id.clone(),
            why: "Errors.".into(),
        };
        world.act(action).await;
        world.set_live(&app.id, &fourth.id).await;
        world.finish().await;
        world.set_live(&app.id, &fifth.id).await;
        watch(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(app.live().await.as_ref(), Some(&fourth.id));
        assert_eq!(world.told_of("deploy.undone").await.len(), 1);
    }));
}
