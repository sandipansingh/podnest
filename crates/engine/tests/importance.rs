//! Apps that sleep when memory is low, with real apps, a real Caddy and the real API, but made-up
//! numbers for the memory. Needs Docker.

mod waking;
mod world;

use std::{
    future::pending,
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        app_sleep::is_asleep,
        importance::{Place, SetImportance, all, all_low},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{servers, services},
    kinds::{DeployState, ServerKind},
    sea_orm::{ActiveValue::Set, EntityTrait},
    values::Json,
};
use podnest_engine::{
    Engine,
    host::ServerUsage,
    importance::{is_low, look},
};
use tokio::sync::Notify;
use waking::{Web, every, send};
use world::{App, World, docker, run, runs};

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

/// Another server with one app that sleeps first. Its ID comes before the one of this server.
async fn another_server(world: &World) -> String {
    let id = "srv_a_silent";
    let server = servers::ActiveModel {
        id: Set(id.into()),
        name: Set("Silent".into()),
        kind: Set(ServerKind::Local),
        roles: Set(Json(serde_json::json!([]))),
        builds_at_once: Set(1),
        status: Set("online".into()),
        ..Default::default()
    };
    let app = world.app("far").await;
    choose(world, &app, Some(Place::First)).await;
    let db = world.cx.db.begin_write().await.unwrap();
    servers::Entity::insert(server).exec_without_returning(&*db).await.unwrap();
    let moved = services::ActiveModel {
        id: Set(app.id.clone()),
        server_id: Set(id.into()),
        ..Default::default()
    };
    services::Entity::update(moved).exec(&*db).await.unwrap();
    db.commit().await.unwrap();
    app.id.clone()
}

/// The silent one only gives up once the other was asked, so they must be asked together.
fn together<'a>(_: &'a Engine, id: &'a str) -> BoxFuture<'a, Result<ServerUsage>> {
    static ASKED: Notify = Notify::const_new();
    Box::pin(async move {
        if id == LOCAL_SERVER {
            ASKED.notify_one();
            return Ok(usage(4 * GB, GB / 10));
        }
        ASKED.notified().await;
        Err(Error::conflict("It is away."))
    })
}

fn never<'a>(_: &'a Engine, id: &'a str) -> BoxFuture<'a, Result<ServerUsage>> {
    Box::pin(async move {
        if id == LOCAL_SERVER { Ok(usage(4 * GB, GB / 10)) } else { pending().await }
    })
}

#[test]
fn a_server_that_does_not_answer_holds_up_no_other() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (test, test_runs) = ready(&world, "test").await;
        world.team.clock.advance(Duration::from_secs(11 * 60));
        world.finish().await;
        choose(&world, &test, Some(Place::First)).await;
        let far = another_server(&world).await;

        let start = Instant::now();
        for _ in 0..3 {
            look(&world.engine, &together).await.unwrap();
            world.team.clock.advance(Duration::from_secs(60));
        }
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
        assert_eq!(all_low(world.cx.db.read()).await.unwrap().len(), 1);

        // Caddy's container does not say who visited. That ends too, and nothing sleeps blindly.
        let in_caddy = |script: &str| {
            docker(&["exec", &world.caddy(), "sh", "-c", script]);
        };
        in_caddy(
            "printf '#!/bin/sh\\nexec sleep 90\\n' > /usr/local/bin/date
             chmod +x /usr/local/bin/date",
        );
        let start = Instant::now();
        look(&world.engine, &together).await.unwrap();
        let took = start.elapsed();
        assert!((5..40).contains(&took.as_secs()), "{took:?}");
        world.finish().await;
        assert_eq!(runs(&test_runs), Some(true));
        in_caddy("rm /usr/local/bin/date");

        // One that never answers at all: the other one's app sleeps all the same.
        let start = Instant::now();
        look(&world.engine, &never).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(40), "{:?}", start.elapsed());
        world.finish().await;
        assert_eq!(runs(&test_runs), Some(false));

        // An app that is deleted for good leaves nothing behind.
        let db = world.cx.db.begin_write().await.unwrap();
        services::Entity::delete_by_id(&far).exec(&*db).await.unwrap();
        db.commit().await.unwrap();
        low_for(&world, 1).await;
        let left: Vec<_> = all(world.cx.db.read()).await.unwrap().into_keys().collect();
        assert_eq!(left, [&*test.id]);
    });
}

#[test]
fn while_somebody_uses_the_first_app_the_next_one_sleeps_at_once() {
    const DOCKERFILE: &str = "FROM busybox:1.37\nCOPY www /www\nRUN chmod +x /www/cgi-bin/long\n\
                              EXPOSE 8080\nCMD [\"httpd\", \"-f\", \"-p\", \"8080\", \"-h\", \"/www\"]\n";
    const LONG: &str = "#!/bin/sh\nprintf 'Content-Type: text/plain\\n\\nhere\\n'\nsleep 60\n";
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (blog, blog_runs) = ready(&world, "blog").await;
        let used = world.app("used").await;
        used.push(&[
            ("Dockerfile", DOCKERFILE),
            ("www/index.html", "used"),
            ("www/cgi-bin/long", LONG),
        ]);
        let used_runs = used.deploy().await.id;
        world.team.clock.advance(Duration::from_secs(11 * 60));
        world.finish().await;
        choose(&world, &used, Some(Place::First)).await;
        choose(&world, &blog, Some(Place::Last)).await;

        let (browser, site) = world.browser("used.apps.test").unwrap();
        let open = browser.get(format!("{site}/cgi-bin/long")).timeout(Duration::from_secs(90));
        let open = open.send().await.unwrap();
        assert_eq!(open.status(), 200);
        low_for(&world, 4).await;
        assert_eq!([runs(&used_runs), runs(&blog_runs)], [Some(true), Some(false)]);
        drop(open);
    });
}
