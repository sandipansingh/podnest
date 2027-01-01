//! Caddy starts again by itself after it stopped, and somebody is told. These tests need Docker.

mod machine;
mod world;

use std::{net::TcpListener, time::Duration};

use machine::{CADDY, Machine, there};
use podnest_actions::areas::{
    doctor::Fix,
    servers::{AddServer, CheckServer},
};
use podnest_core::Secret;
use podnest_db::{
    entities::alerts,
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_engine::{
    doctor::{self, fix},
    front_watch::look,
};
use world::{App, World, docker, run, runs};

const AGAIN: &str = "server.front_restarted";
const DOWN: &str = "server.front_down";
const BACK: &str = "server.front_back";

/// A small install whose Caddy has the restart rule of a real one.
async fn world() -> World {
    let mut world = World::new().await;
    world.has_dashboard();
    docker(&["update", "--restart", "unless-stopped", &world.caddy()]);
    world.wants(serde_json::json!(["server.*"])).await;
    world
}

/// Another Caddy in its place, which listens at this port and does this.
fn replace(world: &World, how: &[&str], port: u16, command: &[&str]) {
    let caddy = world.caddy();
    let network = caddy.replace("-caddy", "-base");
    let user = docker(&["inspect", "-f", "{{.Config.User}}", &caddy]);
    docker(&["rm", "-f", &caddy]);
    let dir = world.config.caddy_socket.parent().unwrap().parent().unwrap().display();
    let port = format!("127.0.0.1:{port}:443");
    let mounts = [
        format!("{dir}/run:/run/caddy"),
        format!("{dir}/config:/config"),
        format!("{dir}/data:/data"),
        format!("{dir}/caddy.json:/etc/caddy/caddy.json:ro"),
    ];
    let mut args = how.to_vec();
    args.extend(["--name", &caddy, "--network", &network, "--user", &user]);
    args.extend(["--restart", "unless-stopped", "-p", &port]);
    args.extend(mounts.iter().flat_map(|mount| ["-v", mount.as_str()]));
    args.push(CADDY);
    args.extend(command);
    docker(&args);
}

const RUN: [&str; 5] = ["caddy", "run", "--config", "/etc/caddy/caddy.json", "--resume"];

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn stop(world: &World) {
    docker(&["stop", "-t", "0", &world.caddy()]);
}

async fn look_after(world: &World, seconds: u64) {
    world.team.clock.advance(Duration::from_secs(seconds));
    look(&world.engine).await.unwrap();
}

async fn told(world: &World) -> [usize; 3] {
    [
        world.told_of(AGAIN).await.len(),
        world.told_of(DOWN).await.len(),
        world.told_of(BACK).await.len(),
    ]
}

async fn open_alerts(world: &World) -> usize {
    let open = alerts::Entity::find()
        .filter(alerts::Column::Rule.eq(DOWN))
        .filter(alerts::Column::State.eq(AlertState::Open));
    open.all(world.cx.db.read()).await.unwrap().len()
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

#[test]
fn a_stopped_caddy_comes_back_and_somebody_is_told_once() {
    run(async {
        let world = world().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        look(&world.engine).await.unwrap();
        stop(&world);

        // One look is not enough: an update may replace it right now.
        look_after(&world, 30).await;
        assert_eq!((runs(&world.caddy()), told(&world).await), (Some(false), [0, 0, 0]));
        look_after(&world, 30).await;
        assert_eq!(runs(&world.caddy()), Some(true));
        comes_back(&app, "one").await;
        for _ in 0..3 {
            look_after(&world, 30).await;
        }
        assert_eq!((told(&world).await, open_alerts(&world).await), ([1, 0, 0], 0));
        let text = world.told_of(AGAIN).await[0]["text"].to_string();
        // Whoever stopped it on purpose reads how to do that.
        assert!(text.contains(&format!("docker update --restart no {}", world.caddy())), "{text}");
    });
}

#[test]
fn a_taken_port_is_named_and_caddy_starts_when_it_is_free() {
    run(async {
        let world = world().await;
        let port = free_port();
        replace(&world, &["create"], port, &RUN);
        let other = TcpListener::bind(("127.0.0.1", port)).unwrap();
        for _ in 0..8 {
            look_after(&world, 30).await;
        }
        assert_eq!((told(&world).await, open_alerts(&world).await), ([0, 1, 0], 1));
        let told_down = world.told_of(DOWN).await.remove(0);
        let text = told_down["text"].to_string();
        assert!(text.contains(&format!("port {port}")), "{text}");
        assert_eq!(told_down["url"], "https://podnest.test/servers/srv_local");

        drop(other);
        // It waits longer after each try, and at most an hour.
        look_after(&world, 1).await;
        assert_eq!(runs(&world.caddy()), Some(false));
        look_after(&world, 3600).await;
        assert_eq!(runs(&world.caddy()), Some(true));
        // It has to stay up for a minute before anybody is told.
        look_after(&world, 30).await;
        assert_eq!(told(&world).await, [0, 1, 0]);
        for _ in 0..3 {
            look_after(&world, 30).await;
        }
        assert_eq!((told(&world).await, open_alerts(&world).await), ([0, 1, 1], 0));
    });
}

#[test]
fn a_caddy_that_is_stopped_on_purpose_stays_stopped() {
    run(async {
        let world = world().await;
        let caddy = world.caddy();
        docker(&["update", "--restart", "no", &caddy]);
        stop(&world);
        for _ in 0..5 {
            look_after(&world, 3600).await;
        }
        assert_eq!((runs(&caddy), told(&world).await), (Some(false), [0, 0, 0]));
        let found = doctor::look(&world.engine).await.unwrap().remove(0);
        assert!(!found.ok && found.can_fix && found.message.contains("on purpose"), "{found:?}");

        // Only a person starts it, and from then on Podnest looks after it again.
        fix(&world.engine, Fix::Caddy).await.unwrap();
        let rule = docker(&["inspect", "-f", "{{.HostConfig.RestartPolicy.Name}}", &caddy]);
        assert_eq!((runs(&caddy), &*rule), (Some(true), "unless-stopped"));
    });
}

#[test]
fn stopping_it_on_purpose_also_ends_the_alert() {
    run(async {
        let world = world().await;
        let port = free_port();
        replace(&world, &["create"], port, &RUN);
        let _other = TcpListener::bind(("127.0.0.1", port)).unwrap();
        look_after(&world, 30).await;
        look_after(&world, 30).await;
        assert_eq!(open_alerts(&world).await, 1);
        docker(&["update", "--restart", "no", &world.caddy()]);
        look_after(&world, 30).await;
        assert_eq!((open_alerts(&world).await, told(&world).await), (0, [0, 1, 0]));
    });
}

#[test]
fn it_does_not_try_for_ever() {
    run(async {
        let mut world = world().await;
        let port = free_port();
        replace(&world, &["create"], port, &RUN);
        let other = TcpListener::bind(("127.0.0.1", port)).unwrap();
        for _ in 0..40 {
            look_after(&world, 3600).await;
        }
        // The second message says that it gave up.
        assert_eq!((told(&world).await, open_alerts(&world).await), ([0, 2, 0], 1));
        let last = world.told_of(DOWN).await[1]["text"].to_string();
        assert!(last.contains(&format!("docker start {}", world.caddy())), "{last}");
        drop(other);
        look_after(&world, 3600).await;
        assert_eq!(runs(&world.caddy()), Some(false));

        // After a restart of Podnest or the server it tries again, and nobody hears it twice.
        world.restart_engine();
        look_after(&world, 30).await;
        look_after(&world, 30).await;
        assert_eq!((runs(&world.caddy()), told(&world).await), (Some(true), [0, 2, 0]));
    });
}

#[test]
fn somebody_who_stops_it_again_and_again_gets_more_time_each_time() {
    run(async {
        let world = world().await;
        let mut waited = Vec::new();
        for _ in 0..4 {
            stop(&world);
            let mut looks = 0;
            while runs(&world.caddy()) == Some(false) {
                look_after(&world, 30).await;
                looks += 1;
            }
            waited.push(looks);
        }
        assert!(waited[0] == 2 && waited.is_sorted() && waited[3] >= 8, "{waited:?}");
        assert_eq!(told(&world).await, [1, 0, 0]);
    });
}

#[test]
fn a_caddy_that_is_just_replaced_is_left_alone() {
    run(async {
        let world = world().await;
        stop(&world);
        look_after(&world, 30).await;
        replace(&world, &["create"], free_port(), &RUN);
        look_after(&world, 30).await;
        assert_eq!((runs(&world.caddy()), told(&world).await), (Some(false), [0, 0, 0]));
    });
}

#[test]
fn a_network_that_is_gone_does_not_keep_caddy_down() {
    run(async {
        let world = world().await;
        let lost = format!("podnest-{}", world.environment);
        docker(&["network", "create", &lost]);
        docker(&["network", "connect", &lost, &world.caddy()]);
        stop(&world);
        docker(&["network", "rm", &lost]);
        look_after(&world, 30).await;
        look_after(&world, 30).await;
        assert_eq!((runs(&world.caddy()), told(&world).await), (Some(true), [1, 0, 0]));
    });
}

#[test]
fn a_caddy_that_crashes_or_is_gone_is_told_once() {
    run(async {
        let world = world().await;
        replace(&world, &["run", "-d"], free_port(), &["false"][..]);
        // Docker waits longer after each crash, so soon it is nearly always waiting.
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            look_after(&world, 30).await;
        }
        assert_eq!((told(&world).await, open_alerts(&world).await), ([0, 1, 0], 1));
        docker(&["rm", "-f", &world.caddy()]);
        for _ in 0..3 {
            look_after(&world, 30).await;
        }
        assert_eq!((told(&world).await, open_alerts(&world).await), ([0, 1, 0], 1));
        let world = self::world().await;
        docker(&["rm", "-f", &world.caddy()]);
        for _ in 0..3 {
            look_after(&world, 30).await;
        }
        assert_eq!(told(&world).await, [0, 1, 0]);
    });
}

#[test]
fn it_works_on_a_connected_server_and_one_that_hangs_holds_up_no_other() {
    run(async {
        let mut world = world().await;
        let folder = tempfile::tempdir().unwrap();
        let (machine, places) = Machine::with_places(folder.path()).await;
        world.restart_with(places.clone());
        let key: Secret = machine.login("root").await.private_key;
        let add =
            AddServer::new(None, "Berlin", "127.0.0.1", machine.port.into(), "root", Some(key));
        let id = world.act(add.unwrap()).await.id;
        world.act(CheckServer { id: id.clone() }).await;
        world.finish().await;
        let running = || there(&["inspect", "-f", "{{.State.Running}}", &places.caddy]).unwrap();

        // Neither a look nor a check starts one that is stopped on purpose.
        there(&["update", "--restart", "no", &places.caddy]).unwrap();
        there(&["stop", "-t", "0", &places.caddy]).unwrap();
        look_after(&world, 30).await;
        look_after(&world, 30).await;
        world.act(CheckServer { id }).await;
        world.finish().await;
        assert_eq!(running(), "false");
        there(&["update", "--restart", "unless-stopped", &places.caddy]).unwrap();
        there(&["start", &places.caddy]).unwrap();
        look_after(&world, 3600).await;

        there(&["stop", "-t", "0", &places.caddy]).unwrap();
        look_after(&world, 30).await;
        look_after(&world, 30).await;
        assert_eq!(running(), "true");
        let told = world.told_of(AGAIN).await;
        assert_eq!(told.len(), 1);
        assert!(told[0]["title"].to_string().contains("Berlin"), "{told:?}");

        // Its SSH server goes away without a word.
        docker(&["pause", &machine.name]);
        stop(&world);
        look_after(&world, 30).await;
        look_after(&world, 30).await;
        assert_eq!(runs(&world.caddy()), Some(true));
        docker(&["unpause", &machine.name]);
        there(&["rm", "-f", &places.caddy]).unwrap();
        there(&["network", "rm", &places.network]).unwrap();
    });
}
