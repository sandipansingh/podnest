//! What is saved but not live, with real containers: `engine` says what it made each one with. The
//! rest is tested in `crates/actions/src/areas/pending_changes`. They need Docker.

mod world;

use podnest_actions::areas::{
    deploys::{RestartApp, Rollback},
    pending_changes::{self, AllPending, PendingChangeKind},
    services::Found,
    volumes::{CreateFile, WriteConfigFile},
};
use podnest_core::Secret;
use podnest_db::testing::both;
use serde_json::json;
use world::{World, run};

async fn all(world: &World, app: &str) -> AllPending {
    let db = world.cx.db.read();
    let found = Found::find_active(db, app).await.unwrap();
    pending_changes::find(&world.cx, db, &found).await.unwrap()
}

/// The names of what waits. Everything must have been compared.
async fn waits(world: &World, app: &str) -> Vec<(String, PendingChangeKind)> {
    let all = all(world, app).await;
    assert!(all.complete);
    assert!(!format!("{all:?}").contains("hunter2"), "{all:?}");
    all.changes.into_iter().map(|one| (one.name, one.change)).collect()
}

#[test]
fn what_waits_goes_away_when_it_is_live() {
    use PendingChangeKind::{Added, Changed};
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("TOKEN", "hunter2").await;
        let page = CreateFile::new(&app.id, "Page", "/app/www/a.html", Secret::from("hunter2 a"));
        let page = world.act(page).await.id;
        app.push_text("one");
        assert_eq!(all(&world, &app.id).await, AllPending::default());
        // `engine` writes the port it found over the settings of the version. That is no change.
        let one = app.deploy().await.id;
        assert_eq!(waits(&world, &app.id).await, []);

        app.change_env("TOKEN", "hunter2 again").await;
        app.set("memory_mb", json!(256)).await;
        let content = Secret::from("hunter2 b");
        world.act(WriteConfigFile { service_id: app.id.clone(), id: page, content }).await;
        let changed = |names: &[&str]| -> Vec<_> {
            names.iter().map(|name| (String::from(*name), Changed)).collect()
        };
        assert_eq!(
            waits(&world, &app.id).await,
            changed(&["memory_mb", "TOKEN", "Page"]),
            "the file, the setting and the env var"
        );
        // A restart makes the container again, with the new file but the old version's settings.
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await.as_ref(), Some(&one));
        assert_eq!(waits(&world, &app.id).await, changed(&["memory_mb", "TOKEN"]));

        app.push_text("two");
        app.queue().await;
        assert!(all(&world, &app.id).await.on_its_way);
        world.finish().await;
        assert_eq!(waits(&world, &app.id).await, []);
        assert_eq!(app.visit("/a.html").await, (200, "hunter2 b".into()));

        // The version from before does not have what is saved, except a file that came later.
        world.act(CreateFile::new(&app.id, "More", "/app/www/b.html", Secret::from("b"))).await;
        assert_eq!(waits(&world, &app.id).await, [("More".into(), Added)]);
        world.act(Rollback { deploy_id: one.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await.as_ref(), Some(&one));
        assert_eq!(waits(&world, &app.id).await, changed(&["memory_mb", "TOKEN"]));
    }));
}
