//! The 16 cases of "Restarts, crashes and power cuts" in `docs/design.md`. They need Docker.
//!
//! | What happened | Test |
//! |---|---|
//! | Restart during a build | `an_interrupted_build_runs_again` in `deploy.rs`, and here |
//! | Restart during the switch | `an_interrupted_switch_is_finished` in `repair.rs` |
//! | Deploys were waiting | here |
//! | A push arrived while down | `a_push_while_podnest_was_off_is_found` in `git.rs` |
//! | A scheduled backup was missed or cut off | `a_plan_makes_missed_backups_once_and_keeps_the_wanted_number` and `a_backup_that_was_cut_off_is_made_again_or_deleted` in `backups.rs` |
//! | A user's scheduled task was missed | `a_job_that_was_missed_is_skipped_or_runs_once_late`, `a_late_run_waits_until_its_app_is_back` and `a_command_is_not_started_again_after_a_restart` in `crons.rs` |
//! | An app started before its database | here |
//! | Many apps start at once on a small server | here |
//! | A volume's disk is not mounted yet | `a_database_never_starts_on_an_empty_volume` in `databases.rs` |
//! | Podnest's database is damaged | here, `damage.rs` in `crates/db`, and `install/tests/on-server.sh` |
//! | Restart during a Podnest update | `install/tests/on-server.sh` |
//! | Certificates | here |
//! | The server's address changed | here |
//! | A container keeps crashing | here |
//! | Another managed server restarts | `a_lost_server_is_reported` in `servers.rs`, `a_lost_server_sends_one_alert_and_nothing_about_its_sites` in `monitoring.rs` |
//! | The server is lost for good | `apps_and_databases_come_back_on_a_new_server` in `backups_own.rs` |

mod world;

use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use podnest_actions::areas::settings::ChangeSettings;
use podnest_core::Config;
use podnest_db::{
    entities::{jobs, notification_targets, services},
    kinds::DeployState,
    queue,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, QueryOrder},
    testing::both,
    values::Json,
};
use podnest_engine::{
    host::LocalHost,
    repair::{Machine, after_start, look_for_crashes, repair},
    routes::Caddy,
    servers::Servers,
    start,
};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;
use world::{SITE, World, docker, run};

const NEEDS_FILE: &str = "FROM busybox:1.37\nCOPY . /app\nCMD wget -q -O /dev/null \
    http://$DB/ || { echo no database at $DB; exit 1; }; exec httpd -f -p $PORT -h /app/www\n";

/// Crashes at every start once there is a file `/broken`, until there is one named `/fixed`.
const BREAKS: &str = "FROM busybox:1.37\nCOPY . /app\nCMD [ ! -e /broken ] || [ -e /fixed ] || \
    { echo key=$API_KEY; echo it is broken; exit 1; }; exec httpd -f -p $PORT -h /app/www\n";

/// What teams were told, oldest first.
async fn told(world: &World) -> Vec<Value> {
    let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id).all(world.cx.db.read()).await;
    let payloads = jobs.unwrap().into_iter().map(|job| job.payload.0);
    // Nobody takes them here, so each one is also waiting for its next try.
    let first = payloads.filter(|p| p["handler"] == "notify" && p["failed_tries"] == 0);
    first.map(|p| p["notice"].clone()).collect()
}

/// Without the events about the disk: they depend on the machine the tests run on.
async fn target(world: &World) {
    let tx = world.cx.db.begin_write().await.unwrap();
    let row = notification_targets::ActiveModel {
        id: Set("ntf_1".into()),
        team_id: Set(world.team.id.clone()),
        provider: Set("slack".into()),
        name: Set("Team".into()),
        settings_sealed: Set("".to_owned().into()),
        events: Set(Json(json!(["app.*", "server.*"]))),
    };
    notification_targets::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

fn machine(boot_id: &str) -> Machine {
    Machine { boot_id: boot_id.into(), booted_at_ms: 1_798_675_200_000 }
}

async fn wait_for(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let start = Instant::now();
    while !done().await {
        assert!(start.elapsed() < Duration::from_secs(60), "not in time: {what}");
        sleep(Duration::from_millis(100)).await;
    }
}

/// Kills engine while it builds, and starts it again after the job counts as interrupted.
async fn crash(world: &mut World, deploy_id: &str) {
    let tries = world.deploy(deploy_id).await.tries;
    wait_for("the build", async || {
        world.work.look().await.unwrap();
        world.deploy(deploy_id).await.tries > tries
    })
    .await;
    sleep(Duration::from_millis(500)).await;
    world.work.kill();
    world.restart_engine();
    world.team.clock.advance(Duration::from_secs(31));
    let (db, clock) = (&world.cx.db, &*world.cx.clock);
    queue::recover(db, clock, podnest_actions::LOCAL_SERVER).await.unwrap();
}

#[test]
fn a_build_that_kills_the_server_twice_stops() {
    run(async {
        let mut world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        app.push(&[
            ("Dockerfile", &SITE.replace("COPY", "RUN sleep 20\nCOPY")),
            ("www/index.html", "two"),
        ]);
        let id = app.queue().await;
        let service = app.id.clone();
        crash(&mut world, &id).await;
        crash(&mut world, &id).await;
        let start = Instant::now();
        world.finish().await;
        repair(&world.engine).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(20), "it was built a third time");
        let deploy = world.deploy(&id).await;
        assert_eq!(deploy.state, DeployState::Failed);
        assert!(deploy.reason.unwrap().contains("interrupted"));
        let row = services::Entity::find_by_id(&service).one(world.cx.db.read()).await.unwrap();
        assert_eq!(row.unwrap().live_deploy_id, Some(live));
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "one");
    });
}

#[test]
fn waiting_deploys_run_after_a_restart() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let mut ids = vec![];
        for name in ["one", "two"] {
            let app = world.app(name).await;
            app.push_text(name);
            ids.push(app.queue().await);
        }
        world.restart_engine();
        world.finish().await;
        for (id, name) in ids.iter().zip(["one", "two"]) {
            assert_eq!(world.deploy(id).await.state, DeployState::Ready);
            let host = format!("{name}.apps.test");
            assert_eq!(world.visit(&host, "/").await.unwrap().1, name);
        }
    }));
}

#[test]
fn an_app_that_starts_before_its_database_comes_up_by_itself() {
    run(async {
        let mut world = World::new().await;
        target(&world).await;
        // Stands for the database.
        let base = world.app("base").await;
        base.push_text("data");
        let base = base.deploy().await.id;
        let app = world.app("shop").await;
        app.env("DB", &format!("{base}:8080")).await;
        app.push(&[("Dockerfile", NEEDS_FILE), ("www/index.html", "one")]);
        let live = app.deploy().await;
        assert_eq!(live.state, DeployState::Ready, "{:?}", live.reason);

        // The server restarts, and the app is up first.
        docker(&["stop", "-t", "0", &base, &live.id]);
        docker(&["start", &live.id]);
        let restarts = || docker(&["inspect", "-f", "{{.RestartCount}}", &live.id]);
        wait_for("some crashes", async || restarts().parse::<u32>().unwrap() >= 4).await;
        world.restart_engine();
        // Podnest looks while the app still waits for its database.
        for _ in 0..5 {
            look_for_crashes(&world.engine).await.unwrap();
            sleep(Duration::from_millis(300)).await;
        }
        docker(&["start", &base]);
        after_start(&world.engine, &machine("second"), async { None }).await.unwrap();
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap(), (200, "one".into()));
        look_for_crashes(&world.engine).await.unwrap();
        // The crashes of before do not count.
        let told = told(&world).await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["text"], "Podnest and all 2 sites are back.");
    });
}

#[test]
fn builds_wait_until_live_sites_answer() {
    run(async {
        let mut world = World::new().await;
        let slow = world.app("slow").await;
        let start = "sleep 6; exec httpd -f -p $PORT -h /app/www";
        slow.push(&[
            ("Dockerfile", &format!("FROM busybox:1.37\nCOPY . /app\nCMD {start}\n")),
            ("www/index.html", "slow"),
        ]);
        let live = slow.deploy().await.id;
        let app = world.app("shop").await;
        app.push_text("one");
        let id = app.queue().await;

        docker(&["restart", "-t", "0", &live]);
        world.restart_engine();
        for _ in 0..6 {
            world.work.look().await.unwrap();
            assert_eq!(world.deploy(&id).await.state, DeployState::Queued);
            sleep(Duration::from_millis(500)).await;
        }
        world.finish().await;
        assert_eq!(world.deploy(&id).await.state, DeployState::Ready);
        assert_eq!(world.visit("slow.apps.test", "/").await.unwrap().1, "slow");
    });
}

#[test]
fn only_deploys_of_before_the_restart_are_named_as_interrupted() {
    run(async {
        let mut world = World::new().await;
        target(&world).await;
        after_start(&world.engine, &machine("first"), async { None }).await.unwrap();
        let mut ids = vec![];
        for name in ["new", "once", "twice"] {
            let app = world.app(name).await;
            let slow = SITE.replace("COPY", "RUN sleep 20\nCOPY");
            app.push(&[("Dockerfile", &slow), ("www/index.html", name)]);
            ids.push(app.queue().await);
        }
        // As a power cut leaves them.
        for (id, tries) in [(&ids[1], 1), (&ids[2], 2)] {
            let tx = world.cx.db.begin_write().await.unwrap();
            let mut row = world.deploy(id).await.into_active_model();
            row.state = Set(DeployState::Building);
            row.tries = Set(tries);
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        }
        world.restart_engine();
        // Without live sites a new build begins at once, maybe before the message is written.
        wait_for("the new build", async || {
            world.work.look().await.unwrap();
            world.deploy(&ids[0]).await.tries == 1
        })
        .await;
        after_start(&world.engine, &machine("second"), async { None }).await.unwrap();
        let told = told(&world).await;
        assert_eq!(
            told.last().unwrap()["text"],
            "Podnest is back.\nInterrupted deploys, which run again: once.\n\
             Stopped, because it was interrupted twice: twice."
        );
    });
}

#[test]
fn certificates_survive_a_restart() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        wait_for("the site", async || world.certificate("shop.apps.test").await.is_some()).await;
        let before = world.certificate("shop.apps.test").await;
        docker(&["kill", &world.caddy()]);
        docker(&["start", &world.caddy()]);
        wait_for("Caddy", async || world.certificate("shop.apps.test").await.is_some()).await;
        assert_eq!(world.certificate("shop.apps.test").await, before);
        repair(&world.engine).await.unwrap();
        assert_eq!(world.certificate("shop.apps.test").await, before);
    });
}

#[test]
fn a_changed_address_is_compared_with_dns() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        target(&world).await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        app.domain("localhost").await;
        // Nobody knows this one, which says nothing.
        app.domain("unknown.invalid").await;
        let at = |last: u8| Some(Ipv4Addr::new(127, 0, 0, last));
        // Each time the server itself restarted.
        let start = async |world: &mut World, boot: &str, address: Option<Ipv4Addr>| {
            world.restart_engine();
            after_start(&world.engine, &machine(boot), async { address }).await.unwrap();
        };
        let warnings = async |world: &World| {
            let mut told = told(world).await;
            told.retain(|message| message["event"] == "server.address_changed");
            told
        };
        start(&mut world, "1", at(9)).await;
        // It moved to where the name leads.
        start(&mut world, "2", at(1)).await;
        // An address that cannot be found out is not a new one.
        start(&mut world, "3", None).await;
        assert_eq!(warnings(&world).await, Vec::<Value>::new());
        for boot in ["4", "5"] {
            start(&mut world, boot, at(2)).await;
        }
        let told = warnings(&world).await;
        assert_eq!(told.len(), 1, "{told:?}");
        let text = told[0]["text"].as_str().unwrap();
        assert!(text.contains("localhost") && text.contains("127.0.0.2"), "{text}");
        assert!(!text.contains("unknown.invalid"), "{text}");
    }));
}

#[test]
fn the_address_is_asked_for_only_after_the_server_restarted() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        // Whether somebody outside was asked.
        let asks = async |world: &mut World, boot: &str, answer: Option<Ipv4Addr>| {
            world.restart_engine();
            let asked = AtomicBool::new(false);
            let address = async {
                asked.store(true, Ordering::Relaxed);
                answer
            };
            after_start(&world.engine, &machine(boot), address).await.unwrap();
            asked.into_inner()
        };
        let address = Some(Ipv4Addr::new(127, 0, 0, 9));
        // Without this one, the first restart would have nothing to compare with.
        assert!(asks(&mut world, "first", address).await);
        assert!(!asks(&mut world, "first", address).await);
        // The network was not there yet, so the next engine asks again.
        assert!(asks(&mut world, "second", None).await);
        assert!(asks(&mut world, "second", address).await);
        assert!(!asks(&mut world, "second", address).await);

        let switch =
            |on: bool| ChangeSettings { values: [("address.look".into(), json!(on))].into() };
        world.act(switch(false)).await;
        assert!(!asks(&mut world, "third", address).await);
        world.act(switch(true)).await;
        assert!(asks(&mut world, "third", address).await);
    }));
}

#[test]
fn an_app_that_keeps_crashing_is_reported_once() {
    run(async {
        let mut world = World::new().await;
        world.has_dashboard();
        target(&world).await;
        let app = world.app("shop").await;
        world.hears_only_about(&app.id).await;
        app.env("API_KEY", "a-very-secret-key").await;
        app.push(&[("Dockerfile", BREAKS), ("www/index.html", "one")]);
        let live = app.deploy().await.id;
        look_for_crashes(&world.engine).await.unwrap();

        // Now it crashes at every start, like after a change in what it depends on.
        docker(&["exec", &live, "touch", "/broken"]);
        docker(&["restart", "-t", "0", &live]);
        let restarts = || docker(&["inspect", "-f", "{{.RestartCount}}", &live]);
        wait_for("some crashes", async || restarts().parse::<u32>().unwrap() >= 4).await;
        for _ in 0..3 {
            world.team.clock.advance(Duration::from_secs(60));
            look_for_crashes(&world.engine).await.unwrap();
        }
        let first = told(&world).await;
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(first[0]["event"], "app.crashing");
        assert_eq!(first[0]["title"], "shop crashes again and again");
        let text = first[0]["text"].as_str().unwrap();
        assert!(text.contains("key=***\nit is broken"), "{text}");
        assert!(!text.contains("a-very-secret-key"), "{text}");
        // It is left to Docker, which waits longer each time.
        assert_eq!(repair(&world.engine).await.unwrap().started, Vec::<String>::new());

        docker(&["stop", "-t", "0", &live]);
        docker(&["cp", "/dev/null", &format!("{live}:/fixed")]);
        docker(&["start", &live]);
        for _ in 0..7 {
            world.team.clock.advance(Duration::from_secs(60));
            look_for_crashes(&world.engine).await.unwrap();
        }
        let told = told(&world).await;
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(told[1]["event"], "app.recovered");
        for told in &told {
            let facts = told["facts"].as_array().unwrap();
            assert_eq!(json!(facts[..2]), World::place());
            assert_eq!(told["url"], app.page().await);
        }
    });
}

#[test]
fn the_owner_hears_about_each_restart_of_the_server_once() {
    run(async {
        let mut world = World::new().await;
        target(&world).await;
        let mut ids = vec![];
        for name in ["one", "two"] {
            let app = world.app(name).await;
            app.push_text(name);
            ids.push(app.deploy().await.id);
        }
        let before = told(&world).await;
        assert_eq!(before, Vec::<Value>::new(), "the first start is no news");

        // Podnest alone restarts, such as for an update.
        world.restart_engine();
        after_start(&world.engine, &Machine::read().await.unwrap(), async { None }).await.unwrap();
        assert_eq!(told(&world).await.len(), 0);

        world.restart_engine();
        after_start(&world.engine, &machine("second"), async { None }).await.unwrap();
        world.restart_engine();
        after_start(&world.engine, &machine("second"), async { None }).await.unwrap();
        let told = told(&world).await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["event"], "server.restarted");
        assert_eq!(told[0]["at_ms"], 1_798_675_200_000_i64);
        assert_eq!(told[0]["text"], "Podnest and all 2 sites are back.");
    });
}

/// Asks engine over its socket how it is.
async fn health(socket: &std::path::Path) -> Value {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };
    let Ok(mut stream) = UnixStream::connect(socket).await else { return Value::Null };
    stream.write_all(b"GET /health HTTP/1.0\r\nHost: engine\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[test]
fn a_damaged_database_stops_podnest_but_not_the_sites() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        let db = &world.cx.db;
        // The first look made it.
        wait_for("a copy", async || !db.copies().unwrap().is_empty()).await;
        // It does not hold the deploy yet, so here is a newer one.
        let good = db.copy("podnest-9", 4).await.unwrap().unwrap();

        let broken = tempfile::tempdir().unwrap();
        let file = broken.path().join("podnest.db");
        std::fs::write(&file, vec![0xAA; 9000]).unwrap();
        let config = Config {
            data_dir: broken.path().to_owned(),
            database_url: format!("sqlite://{}", file.display()),
            engine_socket: broken.path().join("engine.sock"),
            ..Config::default()
        };
        let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config));
        let (stop, socket) = (CancellationToken::new(), config.engine_socket.clone());
        let looked = Arc::new(AtomicBool::new(false));
        let looks = looked.clone();
        let look: podnest_engine::start::Look = Arc::new(move |_| {
            looks.store(true, Ordering::Relaxed);
            Box::pin(async { Ok(()) })
        });
        let token = stop.clone();
        let caddy = Caddy::new(config.caddy_socket.clone());
        let servers = Arc::new(Servers::new(world.cx.clone(), config.clone(), host.clone(), caddy));
        let engine =
            tokio::spawn(async move { start::run(&config, host, servers, look, token).await });
        wait_for("the reason", async || {
            health(&socket).await["message"]
                .as_str()
                .is_some_and(|text| text.contains("podnest-admin restore-database"))
        })
        .await;
        assert!(!looked.load(Ordering::Relaxed), "it worked with a damaged database");
        assert_eq!(app.visit("/").await, (200, "one".into()));

        // Engine goes on by itself once a good copy is there.
        std::fs::remove_file(&file).unwrap();
        std::fs::copy(good, &file).unwrap();
        wait_for("engine", async || health(&socket).await["status"] == "ok").await;
        wait_for("a look for jobs", async || looked.load(Ordering::Relaxed)).await;
        stop.cancel();
        engine.await.unwrap().unwrap();
    });
}
