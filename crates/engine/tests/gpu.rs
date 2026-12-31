//! Real Docker on a machine without a card. Those with a card are only tested by their text, in
//! `src/gpu/look.rs`.

mod world;

use podnest_actions::{
    LOCAL_SERVER,
    areas::gpu::{self, ChangeGpus, LookForGpus},
};
use podnest_db::kinds::DeployState;
use world::{World, run};

#[test]
fn an_app_that_needs_a_card_is_told_what_is_missing_and_the_old_version_stays() {
    run(async {
        let world = World::new().await;
        let found = async || gpu::found(world.cx.db.read(), LOCAL_SERVER).await.unwrap();
        let app = world.app("Model").await;
        app.push_text("one");
        app.deploy().await;
        assert_eq!(found().await, None, "it looked for an app that needs no card");

        world.act(ChangeGpus { service_id: app.id.clone(), count: 1 }).await;
        app.push_text("two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Failed);
        let reason = two.reason.unwrap();
        assert!(reason.contains("This server has no NVIDIA card."), "{reason}");
        assert_eq!(app.visit("/").await, (200, "one".into()));

        world.act(ChangeGpus { service_id: app.id.clone(), count: 0 }).await;
        app.push_text("three");
        app.deploy().await;
        assert_eq!(app.visit("/").await, (200, "three".into()));

        let before = found().await.unwrap();
        assert!(before.cards.is_empty() && before.driver.is_none());
        world.team.clock.advance(std::time::Duration::from_secs(60));
        world.act(LookForGpus { server_id: LOCAL_SERVER.to_owned() }).await;
        world.finish().await;
        assert!(found().await.unwrap().looked_at > before.looked_at);
    });
}
