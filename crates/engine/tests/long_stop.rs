//! Old versions that finish a long piece of work. These need Docker.

mod world;

use std::time::{Duration, Instant};

use podnest_actions::areas::{
    deploys::{Rollback, StopApp},
    teams::limits::{Amounts, CreateLimit},
};
use podnest_db::{kinds::ScopeType, testing::both};
use serde_json::json;
use world::{App, World, docker, run, runs};

/// A website that works for `seconds` more after its signal.
async fn version(app: &App<'_>, text: &str, seconds: u32) -> String {
    let dockerfile = format!(
        "FROM busybox:1.37\nRUN mkdir /www && echo {text} > /www/index.html\n\
         CMD trap 'echo {text} ends; sleep {seconds} & wait $!; echo {text} finished; exit 0' TERM; \
         httpd -f -p $PORT -h /www & while :; do wait; done\n"
    );
    app.push(&[("Dockerfile", &dockerfile)]);
    app.deploy().await.id
}

async fn after(world: &World, seconds: u64) {
    world.team.clock.advance(Duration::from_secs(seconds));
    world.finish().await;
}

#[test]
fn an_old_version_finishes_its_work_while_the_app_goes_on() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("worker").await;
        app.set("docker", json!({ "stop_seconds": 1800 })).await;
        let one = version(&app, "one", 15).await;
        let two = version(&app, "two", 15).await;
        let start = Instant::now();
        after(&world, 31).await;
        // Nothing waits for it, so the next version can go live.
        assert!(start.elapsed() < Duration::from_secs(12), "{:?}", start.elapsed());
        assert_eq!(app.visit("/").await, (200, "two\n".into()));
        after(&world, 6).await;
        assert_eq!(runs(&one), Some(true));
        let start = Instant::now();
        while runs(&one) == Some(true) {
            assert!(start.elapsed() < Duration::from_secs(60), "{}", docker(&["logs", &one]));
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        after(&world, 6).await;
        assert_eq!(docker(&["logs", &one]), "one ends\none finished");

        // Who goes back does not get the container that is about to end.
        let three = version(&app, "three", 1000).await;
        after(&world, 31).await;
        assert_eq!(runs(&two), Some(true));
        world.act(Rollback { deploy_id: two.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "two\n".into()));
        tokio::time::sleep(Duration::from_secs(16)).await;
        after(&world, 31).await;
        assert_eq!(app.visit("/").await, (200, "two\n".into()));
        assert_eq!(app.live().await, Some(two.clone()));

        // Who stops the app does not want it to go on for half an hour.
        assert_eq!(runs(&three), Some(true));
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        after(&world, 61).await;
        assert_eq!(runs(&three), Some(false));
    }));
}

#[test]
fn an_old_version_that_does_not_fit_in_the_limit_of_the_team_gets_a_minute() {
    run(async {
        let world = World::new().await;
        let app = world.app("worker").await;
        app.set("docker", json!({ "stop_seconds": 1800 })).await;
        app.set("memory_mb", json!(64)).await;
        // Enough for one version, but not for two.
        let limit = CreateLimit::new(ScopeType::Team, &world.team.id, Amounts::memory(100));
        world.act(limit).await;
        let one = version(&app, "one", 1000).await;
        version(&app, "two", 1).await;
        after(&world, 31).await;
        assert_eq!(runs(&one), Some(false));
        assert_eq!(app.visit("/").await, (200, "two\n".into()));
    });
}
