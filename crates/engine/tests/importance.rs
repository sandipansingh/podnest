//! Apps that sleep when memory is low, with real apps, a real Caddy and the real API, but made-up
//! numbers for the memory. Needs Docker.

mod waking;
mod world;

use std::time::Duration;

use podnest_actions::areas::{
    app_sleep::is_asleep,
    importance::{Place, SetImportance, all_low},
};
use podnest_db::kinds::DeployState;
use podnest_engine::{
    host::ServerUsage,
    importance::{is_low, look},
};
use waking::{Web, every, send};
use world::{App, World, run, runs};

const GB: u64 = 1024 * 1024 * 1024;

fn usage(total: u64, free: u64) -> ServerUsage {
    let memory_used_bytes = total - free;
    ServerUsage { memory_total_bytes: total, memory_used_bytes, ..Default::default() }
}

/// So many minutes pass, and the server has little memory all the time.
async fn low_for(world: &World, minutes: u32) {
    for _ in 0..minutes {
        look(&world.engine, &|_, _| Box::pin(async { Ok(usage(4 * GB, GB / 10)) })).await.unwrap();
        world.finish().await;
        world.team.clock.advance(Duration::from_secs(60));
    }
}

async fn ready<'a>(world: &'a World, name: &str) -> (App<'a>, String) {
    let app = world.app(name).await;
    app.push_text(name);
    let live = app.deploy().await;
    assert_eq!(live.state, DeployState::Ready);
    (app, live.id)
}

async fn choose(world: &World, app: &App<'_>, place: Option<Place>) {
    world.act(SetImportance { service_id: app.id.clone(), place }).await;
    world.finish().await;
}

async fn told(world: &World) -> usize {
    world.told_of("app.memory_asleep").await.len()
}

#[test]
fn memory_is_low_when_hardly_any_is_free() {
    assert!(is_low(usage(4 * GB, GB / 4)));
    assert!(!is_low(usage(4 * GB, GB / 2)));
    // A tenth of a large server is still a lot.
    assert!(!is_low(usage(64 * GB, 2 * GB)));
    assert!(is_low(usage(64 * GB, GB / 2)));
    // Nobody knows.
    assert!(!is_low(ServerUsage::default()));
}

#[test]
fn the_apps_that_were_chosen_sleep_in_order_and_no_other() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        world.wants_messages().await;
        let (shop, shop_runs) = ready(&world, "shop").await;
        let (blog, blog_runs) = ready(&world, "blog").await;
        let (test, test_runs) = ready(&world, "test").await;
        let running = || [&shop_runs, &blog_runs, &test_runs].map(|id| runs(id) == Some(true));
        // What was started a moment ago stays on for a while.
        world.team.clock.advance(Duration::from_secs(11 * 60));
        world.finish().await;

        // Nobody chose anything, so nothing ever happens, and nothing is written down.
        low_for(&world, 10).await;
        assert_eq!(running(), [true, true, true]);
        assert!(all_low(world.cx.db.read()).await.unwrap().is_empty());

        choose(&world, &blog, Some(Place::Last)).await;
        choose(&world, &test, Some(Place::First)).await;
        low_for(&world, 3).await;
        assert_eq!(running(), [true, true, true], "not for a short moment");
        // It was fine in between, so the time starts again.
        look(&world.engine, &|_, _| Box::pin(async { Ok(usage(4 * GB, 2 * GB)) })).await.unwrap();
        assert!(all_low(world.cx.db.read()).await.unwrap().is_empty());
        low_for(&world, 3).await;
        assert_eq!(running(), [true, true, true]);
        low_for(&world, 1).await;
        assert_eq!(running(), [true, true, false]);
        assert_eq!(told(&world).await, 1);
        // The next one only after a pause, and the one without a choice never.
        low_for(&world, 2).await;
        assert_eq!(running(), [true, true, false]);
        low_for(&world, 2).await;
        assert_eq!(running(), [true, false, false]);
        low_for(&world, 15).await;
        assert_eq!(running(), [true, false, false]);
        assert!(!is_asleep(world.cx.db.read(), &shop.id).await.unwrap());
        assert_eq!(told(&world).await, 2);

        // The part for apps that nobody visits leaves it asleep.
        every(&world, "app_sleep").await;
        world.finish().await;
        assert_eq!(running(), [true, false, false]);

        // A visitor wakes it, and it stays on for a while although memory is still low.
        let answer = send(&world, world.ask("GET", "test.apps.test", "/")).await;
        assert_eq!(answer.status(), 200);
        assert_eq!(answer.text().await.unwrap().trim(), "test");
        world.finish().await;
        low_for(&world, 9).await;
        assert_eq!(running(), [true, false, true]);
        low_for(&world, 5).await;
        assert_eq!(running(), [true, false, false]);
        assert_eq!(told(&world).await, 2, "the team knows");

        // Who wants it to stay on again gets it back at once.
        choose(&world, &blog, None).await;
        assert_eq!(running(), [true, true, false]);
        low_for(&world, 20).await;
        assert_eq!(running(), [true, true, false]);

        // The real numbers of this machine.
        every(&world, "importance").await;
    });
}
