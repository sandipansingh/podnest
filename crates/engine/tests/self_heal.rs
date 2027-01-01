//! Apps that run but no longer answer, with real containers.

mod world;

use std::time::Duration;

use podnest_actions::areas::{
    app_sleep::set_asleep,
    deploys::StopApp,
    self_heal::{SetSelfHeal, seen},
};
use podnest_db::{
    entities::{alerts, audit_events},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use podnest_engine::{
    repair::{Machine, after_start, repair},
    self_heal::look,
};
use serde_json::{Value, json};
use world::{App, World, docker, run, runs};

/// The program stays, but does nothing more. A signal from inside would not reach it.
fn hang(container: &str) {
    docker(&["kill", "-s", "STOP", container]);
}

fn started(container: &str) -> String {
    docker(&["inspect", "-f", "{{.State.StartedAt}}", container])
}

async fn heals(world: &World, app: &App<'_>) {
    world.act(SetSelfHeal { service_id: app.id.clone(), on: true }).await;
}

/// So many looks, a minute apart, with the restarts that they order.
async fn minutes(world: &World, count: u32) {
    for _ in 0..count {
        world.team.clock.advance(Duration::from_secs(60));
        look(&world.engine).await.unwrap();
        world.finish().await;
    }
}

async fn sleeps(world: &World, app: &App<'_>, asleep: bool) {
    let tx = world.cx.db.begin_write().await.unwrap();
    set_asleep(&tx, &app.id, asleep).await.unwrap();
    tx.commit().await.unwrap();
}

async fn restarts(world: &World) -> usize {
    let events = audit_events::Entity::find()
        .filter(audit_events::Column::Action.eq("self_heal.restart"))
        .all(world.cx.db.read());
    events.await.unwrap().len()
}

async fn told(world: &World) -> Vec<Value> {
    let mut all = Vec::new();
    for event in ["app.restarted", "app.unresponsive", "app.recovered"] {
        all.extend(world.told_of(event).await);
    }
    all
}

async fn open_alerts(world: &World) -> Vec<String> {
    let open = alerts::Entity::find().filter(alerts::Column::State.eq(AlertState::Open));
    let open = open.all(world.cx.db.read()).await.unwrap().into_iter().map(|alert| alert.rule);
    // The disk of the test machine may be full.
    open.filter(|rule| rule.starts_with("app.")).collect()
}

#[test]
fn an_app_that_hangs_is_restarted_and_keeps_its_files() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        world.has_dashboard();
        world.wants(json!(["app.*"])).await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        docker(&["exec", &live, "sh", "-c", "echo mine > /app/www/note"]);
        let first = started(&live);

        // Off, which is the default, nothing happens and nothing is saved.
        hang(&live);
        minutes(&world, 6).await;
        assert_eq!(started(&live), first);
        assert_eq!(seen(world.cx.db.read(), &app.id).await.unwrap(), None);
        docker(&["kill", "-s", "CONT", &live]);

        heals(&world, &app).await;
        minutes(&world, 5).await;
        assert_eq!(restarts(&world).await, 0, "it answers");
        hang(&live);
        minutes(&world, 2).await;
        assert_eq!(started(&live), first, "too soon");
        minutes(&world, 1).await;
        assert_ne!(started(&live), first);
        assert_eq!(app.visit("/note").await, (200, "mine\n".into()));
        assert_eq!(restarts(&world).await, 1);
        assert_eq!(open_alerts(&world).await, ["app.restarted"]);
        minutes(&world, 6).await;
        assert_eq!(restarts(&world).await, 1);
        assert_eq!(open_alerts(&world).await, Vec::<String>::new());
        let told = told(&world).await;
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(told[0]["event"], "app.restarted");
        assert_eq!(told[1]["event"], "app.recovered");
        for told in &told {
            assert_eq!(told["facts"], World::place());
            assert_eq!(told["url"], app.page().await);
        }
        // The usual repair has nothing to do.
        assert_eq!(repair(&world.engine).await.unwrap(), Default::default());
    }));
}

/// Answers until it was restarted once. Then it only sits there.
const NEVER_AGAIN: &str = "FROM busybox:1.37\nCOPY . /app\nCMD if [ -e /once ]; then exec sleep \
                           9999; fi; touch /once; exec httpd -f -p $PORT -h /app/www\n";

#[test]
fn podnest_stops_trying_when_restarts_do_not_help() {
    run(async {
        let mut world = World::new().await;
        world.wants(json!(["app.*"])).await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", NEVER_AGAIN), ("www/index.html", "one")]);
        let live = app.deploy().await.id;
        let id = app.id.clone();
        heals(&world, &app).await;
        minutes(&world, 1).await;
        hang(&live);
        minutes(&world, 5).await;
        assert_eq!(restarts(&world).await, 1);
        // A restart of Podnest does not make it count anew.
        world.restart_engine();
        // It waits for the live sites first, so this one answers for a moment.
        let site = "httpd -p $PORT -h /app/www";
        docker(&["exec", &live, "sh", "-c", site]);
        let machine = Machine::read().await.unwrap();
        after_start(&world.engine, &machine, async { None }).await.unwrap();
        docker(&["exec", &live, "killall", "httpd"]);
        minutes(&world, 25).await;
        assert_eq!(restarts(&world).await, 3);
        assert_eq!(open_alerts(&world).await, ["app.unresponsive"]);
        assert!(seen(world.cx.db.read(), &id).await.unwrap().unwrap().gave_up);
        world.team.clock.advance(Duration::from_secs(3 * 24 * 3600));
        minutes(&world, 6).await;
        assert_eq!(restarts(&world).await, 3, "also days later");
        let messages = told(&world).await;
        assert_eq!(messages.len(), 2, "{messages:?}");
        let text = messages[1]["text"].as_str().unwrap();
        assert!(text.contains("3 restarts in a row did not help"), "{text}");

        // It works again, because a person did something.
        docker(&["exec", &live, "rm", "/once"]);
        docker(&["restart", "-t", "0", &live]);
        minutes(&world, 6).await;
        assert_eq!(open_alerts(&world).await, Vec::<String>::new());
        assert_eq!(told(&world).await.len(), 3);
        assert_eq!(runs(&live), Some(true));
    });
}

#[test]
fn an_app_that_is_stopped_or_never_answered_is_left_alone() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        heals(&world, &app).await;
        minutes(&world, 1).await;
        // As an app that sleeps: its container is there, but does not run.
        docker(&["stop", "-t", "0", &live]);
        minutes(&world, 5).await;
        assert_eq!((runs(&live), restarts(&world).await), (Some(false), 0));
        docker(&["start", &live]);

        // It just falls asleep, and hangs meanwhile.
        sleeps(&world, &app, true).await;
        hang(&live);
        minutes(&world, 5).await;
        assert_eq!(restarts(&world).await, 0);
        docker(&["kill", "-s", "CONT", &live]);
        sleeps(&world, &app, false).await;
        minutes(&world, 1).await;

        // A person stops it after a restart was ordered. The person wins.
        hang(&live);
        for _ in 0..3 {
            world.team.clock.advance(Duration::from_secs(60));
            look(&world.engine).await.unwrap();
        }
        assert_eq!(restarts(&world).await, 1);
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        minutes(&world, 6).await;
        assert_eq!((runs(&live), restarts(&world).await), (Some(false), 1));
        assert_eq!(open_alerts(&world).await, Vec::<String>::new());

        // It hung before Podnest saw a single answer, so nobody knows whether it ever gives one.
        let other = world.app("other").await;
        other.push_text("two");
        let quiet = other.deploy().await.id;
        heals(&world, &other).await;
        hang(&quiet);
        minutes(&world, 5).await;
        assert_eq!(restarts(&world).await, 1);
    });
}

#[test]
fn only_the_copy_that_hangs_is_restarted() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.set("copies", json!(2)).await;
        app.push_text("one");
        let live = app.deploy().await.id;
        let second = format!("{live}-2");
        heals(&world, &app).await;
        minutes(&world, 2).await;
        // Both were asked at the same moment, and both answers arrived.
        let saw = seen(world.cx.db.read(), &app.id).await.unwrap().unwrap();
        assert_eq!(saw.answered, [live.clone(), second.clone()].into());
        let before = (started(&live), started(&second));
        // The longer question, to the second one, must survive those to the first.
        hang(&second);
        minutes(&world, 3).await;
        assert_eq!(started(&live), before.0);
        assert_ne!(started(&second), before.1);
        assert_eq!(restarts(&world).await, 1);
    });
}
