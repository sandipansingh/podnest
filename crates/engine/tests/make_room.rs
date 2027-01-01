//! Making room on a full disk: what goes, and above all what stays. They need Docker.
//!
//! The disk of this computer is as full as it is. So most tests say that 0% is too full, which no
//! person can choose: then everything goes that may go at all.

mod machine;
mod world;

use std::{fs, process::Command, time::Duration};

use machine::{Machine, second_docker, there};
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        app_sleep::set_asleep,
        compose::{CreateCompose, Stack, StopCompose},
        deploys::{CreateDeploy, ResumeDeploys, Rollback, StartApp, StopApp},
        make_room::{KeepVersions, MakeRoom, Rules, is_busy, last},
        servers::{AddServer, CheckServer},
        swarm::{self, Placed},
    },
};
use podnest_core::{Secret, new_id};
use podnest_db::{
    entities::{audit_events, deploys, jobs},
    kinds::DeployState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use podnest_engine::make_room::{make_room, order_due};
use serde_json::json;
use world::{App, World, docker, make_room_rules, run, runs};

async fn rules(world: &World, rules: Rules) {
    make_room_rules(&world.cx, rules).await;
}

/// Whatever is on the disk, it is too full.
async fn always_full(world: &World) {
    rules(world, Rules { percent: 0, ..Rules::default() }).await;
}

/// Cleans until nothing goes any more. The versions in these tests are tiny, and one cleaning ends when
/// a whole round of them did not free anything worth it.
async fn clean(world: &World, by_person: bool) -> u32 {
    let mut versions = 0;
    loop {
        let done = make_room(&world.engine, LOCAL_SERVER, by_person).await.unwrap();
        if done.versions == 0 {
            return versions;
        }
        versions += done.versions;
    }
}

fn has(image: &str) -> bool {
    !docker(&["images", "-q", image]).is_empty()
}

fn image(app: &str, deploy: &str) -> String {
    format!("podnest-app/{app}:{deploy}")
}

/// Which of these versions still have their image.
fn left(app: &str, versions: &[deploys::Model]) -> Vec<bool> {
    versions.iter().map(|row| has(&image(app, &row.id))).collect()
}

async fn versions(app: &App<'_>, count: usize) -> Vec<deploys::Model> {
    ends_quickly(app).await;
    let mut all = Vec::new();
    for number in 1..=count {
        app.push_text(&format!("version {number}"));
        let row = app.deploy().await;
        assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
        all.push(row);
    }
    all
}

/// The web server of the tests does not listen to a stop, which would cost 10 seconds each time.
async fn ends_quickly(app: &App<'_>) {
    app.set("docker", json!({ "init": true })).await;
}

/// The versions that are not live any more have finished their last requests. Until then they stay.
async fn settle(world: &World) {
    world.team.clock.advance(Duration::from_secs(31));
    world.finish().await;
}

/// The files of a site in one file, as from a person's computer.
fn packed(text: &str) -> Vec<u8> {
    let folder = tempfile::tempdir().unwrap();
    fs::create_dir(folder.path().join("www")).unwrap();
    fs::write(folder.path().join("Dockerfile"), world::SITE).unwrap();
    fs::write(folder.path().join("www/index.html"), text).unwrap();
    let args = ["-czf", "-", "-C", folder.path().to_str().unwrap(), "."];
    let out = Command::new("tar").args(args).output().unwrap();
    assert!(out.status.success());
    out.stdout
}

#[test]
fn a_full_disk_costs_only_old_versions_that_a_commit_can_bring_back() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        let shop = world.app("shop").await;
        let old = versions(&shop, 5).await;
        let folder = world.upload_app("folder").await;
        ends_quickly(&folder).await;
        let mut uploads = Vec::new();
        for text in ["one", "two", "three"] {
            uploads.push(folder.upload(&packed(text)).await);
        }

        // What Podnest did not make, with names that look like its own.
        let foreign = format!("podnest-test/{}:{}", shop.id, old[0].id);
        let unknown = image(&shop.id, &new_id("dep"));
        for name in [&foreign, &unknown] {
            docker(&["tag", &image(&shop.id, &old[0].id), name]);
        }
        let stopped = new_id("podnest-test");
        docker(&["create", "--name", &stopped, "busybox:1.37", "true"]);
        let volume = new_id("podnest-test");
        docker(&["volume", "create", &volume]);

        always_full(&world).await;
        // The last visitors of the old ones may still wait for an answer.
        assert_eq!(make_room(&world.engine, LOCAL_SERVER, false).await.unwrap().versions, 0);
        settle(&world).await;
        let done = make_room(&world.engine, LOCAL_SERVER, false).await.unwrap();
        // Two rounds in a row did not help, so versions are not what fills this disk. Unless a test
        // beside this one freed something in that moment: then it goes on.
        if done.versions == 2 {
            assert!(done.problem.as_ref().unwrap().contains("not what fills this disk"));
            assert_eq!(left(&shop.id, &old), [false, false, true, true, true]);
        }
        assert_eq!(last(world.cx.db.read(), LOCAL_SERVER).await.unwrap(), Some(done.clone()));
        assert_eq!(done.versions + clean(&world, false).await, 3);

        assert_eq!(left(&shop.id, &old), [false, false, false, true, true]);
        assert_eq!(runs(&old[4].id), Some(true));
        assert_eq!(shop.visit("/").await, (200, "version 5".into()));
        // Nobody else has these files any more.
        assert_eq!(left(&folder.id, &uploads), [true; 3]);
        assert!(has(&foreign) && has(&unknown));
        assert_eq!(runs(&stopped), Some(false));
        docker(&["volume", "inspect", &volume]);

        // People hear of it.
        let told = async || -> String {
            let all = world.told_of("disk.cleaned").await;
            let texts = all.iter().map(|notice| notice["text"].as_str().unwrap().to_owned());
            // What tests beside this one freed is told too, without a version.
            texts.filter(|text| text.contains("old version")).collect()
        };
        let before = told().await;
        assert!(before.contains("shop in My Shop #1"), "{before}");
        assert!(before.contains("#3."), "{before}");
        let events = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("versions.remove"))
            .all(world.cx.db.read())
            .await
            .unwrap();
        // One each time the oldest one went.
        assert_eq!(events.len(), 3);

        // The one before still can come back, and a new deploy works without the cache.
        world.act(Rollback { deploy_id: old[3].id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.visit("/").await, (200, "version 4".into()));
        assert_eq!(folder.visit("/").await, (200, "three".into()));

        // There is nothing more to give up, so nobody hears of it again.
        make_room(&world.engine, LOCAL_SERVER, false).await.unwrap();
        assert_eq!(left(&shop.id, &old), [false, false, false, true, true]);
        assert_eq!(told().await, before);

        settle(&world).await;
        // A person can decide about the uploaded ones.
        assert_eq!(clean(&world, true).await, 1);
        assert_eq!(left(&folder.id, &uploads), [false, true, true]);

        docker(&["rm", &stopped]);
        docker(&["volume", "rm", &volume]);
        docker(&["rmi", &foreign, &unknown]);
    }));
}

#[test]
fn a_server_with_room_keeps_everything() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let all = versions(&app, 3).await;
        rules(&world, Rules { percent: 100, ..Rules::default() }).await;
        make_room(&world.engine, LOCAL_SERVER, false).await.unwrap();
        // Also if a person asks for it: that only empties the cache.
        make_room(&world.engine, LOCAL_SERVER, true).await.unwrap();
        assert_eq!(left(&app.id, &all), [true; 3]);
        // Switched off after it was ordered.
        rules(&world, Rules { percent: 0, automatic: false, kept: 10 }).await;
        make_room(&world.engine, LOCAL_SERVER, false).await.unwrap();
        assert_eq!(left(&app.id, &all), [true; 3]);
    });
}

#[test]
fn two_apps_from_one_image_do_not_take_it_from_each_other() {
    run(async {
        let world = World::new().await;
        let base = "nginx:1.29-alpine";
        // Somebody uses it on this server. Otherwise its own name goes as soon as an app has it.
        docker(&["pull", "-q", base]);
        let apps = [world.image_app("one", base).await, world.image_app("two", base).await];
        let mut all = Vec::new();
        for app in &apps {
            app.set("port", json!(80)).await;
            let mut rows = Vec::new();
            for _ in 0..3 {
                let row = app.deploy().await;
                assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
                rows.push(row);
            }
            all.push(rows);
        }
        always_full(&world).await;
        // By itself it does not: the image can be gone from its registry.
        assert_eq!(make_room(&world.engine, LOCAL_SERVER, false).await.unwrap().versions, 0);
        // The first app gives up versions, the second one keeps all of its own.
        world.act(KeepVersions { service_id: apps[0].id.clone(), kept: Some(1) }).await;
        world.team.clock.advance(Duration::from_secs(601));
        world.finish().await;
        assert_eq!(left(&apps[0].id, &all[0]), [false, true, true]);
        assert_eq!(left(&apps[1].id, &all[1]), [true; 3]);

        clean(&world, true).await;
        for (app, rows) in apps.iter().zip(&all) {
            assert_eq!(left(&app.id, rows), [false, true, true]);
            assert_eq!(app.visit("/").await.0, 200);
            world.act(Rollback { deploy_id: rows[1].id.clone() }).await;
            world.finish().await;
            assert_eq!(app.live().await.as_ref(), Some(&rows[1].id));
            assert_eq!(app.visit("/").await.0, 200);
        }
        assert!(has(base));
    });
}

#[test]
fn stopped_and_sleeping_apps_can_start_again() {
    run(async {
        let world = World::new().await;
        let stopped = world.app("stopped").await;
        let first = versions(&stopped, 3).await;
        world.act(StopApp { id: stopped.id.clone() }).await;
        let asleep = world.app("asleep").await;
        let second = versions(&asleep, 3).await;
        settle(&world).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        set_asleep(&tx, &asleep.id, true).await.unwrap();
        tx.commit().await.unwrap();
        // Even the containers are gone, so nothing but the rules protects the images.
        for row in first.iter().chain(&second) {
            docker(&["rm", "-f", &row.id]);
        }
        always_full(&world).await;
        clean(&world, true).await;
        assert_eq!(left(&stopped.id, &first), [false, true, true]);
        assert_eq!(left(&asleep.id, &second), [false, true, true]);
        world.act(StartApp { id: stopped.id.clone() }).await;
        world.finish().await;
        assert_eq!(stopped.visit("/").await, (200, "version 3".into()));
    });
}

#[test]
fn a_rollback_wins_or_is_told_that_it_is_too_late() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        let all = versions(&app, 5).await;
        always_full(&world).await;

        settle(&world).await;

        // Ordered before the cleaning, and done after it.
        world.act(Rollback { deploy_id: all[0].id.clone() }).await;
        clean(&world, false).await;
        assert_eq!(left(&app.id, &all), [true, false, false, true, true]);
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version 1".into()));

        // Too late: the app goes on as it was.
        world.act(Rollback { deploy_id: all[1].id.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await.as_ref(), Some(&all[0].id));
        assert_eq!(app.visit("/").await, (200, "version 1".into()));

        // Both at once. Whoever is first, the app runs and its image is there.
        for wait_ms in [0, 5, 20] {
            world.act(ResumeDeploys { service_id: app.id.clone(), publish_newest: false }).await;
            world.finish().await;
            let all = versions(&app, 3).await;
            settle(&world).await;
            let live = app.live().await.unwrap();
            assert_eq!(live, all[2].id);
            let back = async {
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                world.act(Rollback { deploy_id: all[0].id.clone() }).await;
                world.finish().await;
            };
            tokio::join!(clean(&world, false), back);
            let now = app.live().await.unwrap();
            let kept = has(&image(&app.id, &all[0].id));
            assert_eq!(now, if kept { &all[0].id } else { &live }.clone());
            // The live one and the one before stay. After the rollback those are `all[0]` and `live`.
            assert!(has(&image(&app.id, &live)) && (kept || has(&image(&app.id, &all[1].id))));
            assert_eq!(app.visit("/").await.0, 200);
        }
    }));
}

#[test]
fn a_person_chooses_how_many_stay() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        world.act(KeepVersions { service_id: app.id.clone(), kept: Some(2) }).await;
        let all = versions(&app, 5).await;
        // The versions go when they fall asleep, after a while.
        world.team.clock.advance(Duration::from_secs(60));
        world.finish().await;
        assert_eq!(left(&app.id, &all), [false, false, true, true, true]);
        // An image that could not be deleted then, and one from before this number.
        docker(&["tag", &image(&app.id, &all[4].id), &image(&app.id, &all[0].id)]);
        world.act(KeepVersions { service_id: app.id.clone(), kept: Some(1) }).await;
        world.finish().await;
        assert_eq!(left(&app.id, &all), [true, false, true, true, true]);
        world.team.clock.advance(Duration::from_secs(601));
        world.finish().await;
        assert_eq!(left(&app.id, &all), [false, false, false, true, true]);
        assert_eq!(app.visit("/").await, (200, "version 5".into()));
    });
}

#[test]
fn projects_keep_what_they_run_and_the_version_before() {
    run(async {
        let world = World::new().await;
        let mut stack = Stack::new("services: { web: { build: ., init: true, expose: [80] } }");
        let dockerfile = "FROM busybox:1.37\nRUN mkdir /www && echo hi > /www/index.html\n\
                          CMD exec httpd -f -h /www\n";
        stack.files.insert("Dockerfile".into(), dockerfile.into());
        let new = CreateCompose::new(&world.environment, "stack", stack);
        let id = world.act(new).await.id;
        world.remember_images(&id);
        let mut all = Vec::new();
        for _ in 0..4 {
            let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
            world.finish().await;
            let row = world.deploy(&deploy).await;
            assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
            all.push(row);
        }
        let left = || -> Vec<bool> {
            all.iter().map(|row| has(&format!("podnest-app/{id}:{}-web", row.id))).collect()
        };
        assert_eq!(left(), [true; 4]);
        settle(&world).await;
        always_full(&world).await;
        clean(&world, false).await;
        assert_eq!(left(), [true; 4]);
        // On a Docker Swarm other servers run its versions too, so all of them stay.
        let tx = world.cx.db.begin_write().await.unwrap();
        swarm::place(&tx, &id, &Placed::default()).await.unwrap();
        tx.commit().await.unwrap();
        clean(&world, true).await;
        assert_eq!(left(), [true; 4]);
        let tx = world.cx.db.begin_write().await.unwrap();
        swarm::forget(&tx, &id).await.unwrap();
        tx.commit().await.unwrap();
        clean(&world, true).await;
        assert_eq!(left(), [false, false, true, true]);
        world.act(Rollback { deploy_id: all[2].id.clone() }).await;
        world.finish().await;
        assert_eq!(world.service(&id).await.live_deploy_id.as_ref(), Some(&all[2].id));
        world.act(StopCompose { id: id.clone() }).await;
        world.finish().await;
    });
}

#[test]
fn it_looks_by_itself_and_not_again_at_once() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let waiting = async || is_busy(world.cx.db.read(), LOCAL_SERVER).await.unwrap();
        rules(&world, Rules { percent: 0, automatic: false, kept: 10 }).await;
        order_due(&world.engine).await.unwrap();
        assert!(!waiting().await);
        rules(&world, Rules { percent: 100, ..Rules::default() }).await;
        order_due(&world.engine).await.unwrap();
        assert!(!waiting().await);

        always_full(&world).await;
        order_due(&world.engine).await.unwrap();
        order_due(&world.engine).await.unwrap();
        assert!(waiting().await);
        let count = async || {
            let all = jobs::Entity::find().all(world.cx.db.read()).await.unwrap();
            all.iter().filter(|job| job.payload.0["handler"] == "make_room").count()
        };
        assert_eq!(count().await, 1);
        world.finish().await;
        assert!(last(world.cx.db.read(), LOCAL_SERVER).await.unwrap().is_some());

        // The disk is as full as before.
        world.team.clock.advance(Duration::from_secs(2 * 60 * 60));
        order_due(&world.engine).await.unwrap();
        assert!(!waiting().await);
        world.team.clock.advance(Duration::from_secs(23 * 60 * 60));
        order_due(&world.engine).await.unwrap();
        assert_eq!(count().await, 2);
        world.finish().await;
        world.act(MakeRoom { server_id: LOCAL_SERVER.into() }).await;
        assert!(waiting().await);
        world.finish().await;
    }));
}

/// A second Docker with its data on a disk of about 5 GB, made by hand on an own machine:
/// ```sh
/// truncate -s 5G /tmp/small.img && mkfs.ext4 -q /tmp/small.img
/// mkdir /tmp/small && mount -o loop /tmp/small.img /tmp/small
/// unshare -n sh -c 'ip link set lo up; exec dockerd --data-root /tmp/small/docker \
///   --exec-root /tmp/small-run -p /tmp/small.pid -H unix:///tmp/small.sock' &
/// docker save busybox:1.37 caddy:2.11.9-alpine | docker -H unix:///tmp/small.sock load
/// export PODNEST_TEST_SECOND_DOCKER=/tmp/small.sock
/// ```
#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER with a small disk"]
fn a_small_disk_of_another_server_gets_room_and_stops_there() {
    run(async {
        assert_ne!(second_docker(), "/var/run/docker.sock");
        let root = there(&["info", "-f", "{{.DockerRootDir}}"]).unwrap();
        let mut world = World::new().await;
        world.wants_messages().await;
        // As it is for everybody. The world switches it off.
        rules(&world, Rules::default()).await;
        let folder = tempfile::tempdir().unwrap();
        let disk = format!("{root}:{root}:ro");
        let (machine, places) = Machine::with_places_and(folder.path(), &[disk]).await;
        let (caddy, network) = (places.caddy.clone(), places.network.clone());
        world.restart_with(places);
        let key: Secret = machine.login("root").await.private_key;
        let port = machine.port.into();
        let add = AddServer::new(None, "Second", "127.0.0.1", port, "root", Some(key)).unwrap();
        let server = world.act(add).await.id;
        world.act(CheckServer { id: server.clone() }).await;
        world.finish().await;

        let host = world.engine.host(&server).await.unwrap();
        let free_mb = async || host.disk().await.unwrap().free_bytes / 1024 / 1024;
        let start = free_mb().await;
        assert!((2_500..8_000).contains(&start), "this is no small disk: {start} MB are free");

        there(&["volume", "create", "important"]).unwrap();
        there(&["tag", "busybox:1.37", "somebody/else:1"]).unwrap();
        let app = world.app_on(&server, "big").await;
        ends_quickly(&app).await;
        // Podnest's own server has as many versions, and its disk is none of this.
        let here = world.app("here").await;
        let others = versions(&here, 3).await;
        let mut all = Vec::new();
        while free_mb().await >= 2048 {
            // Podnest itself keeps only 10.
            assert!(all.len() < 10, "{} MB are still free", free_mb().await);
            order_due(&world.engine).await.unwrap();
            assert!(!is_busy(world.cx.db.read(), &server).await.unwrap(), "too early");
            // 320 MB that nobody can make smaller, which other versions do not have. Docker 28 keeps
            // them once and Docker 29 twice, so 9 or 5 versions fill the disk.
            let dockerfile = format!(
                "FROM busybox:1.37\nCOPY . /app\nRUN head -c 320000000 /dev/urandom > /{}\n\
                 CMD exec httpd -f -p $PORT -h /app/www\n",
                all.len()
            );
            app.push(&[("Dockerfile", &dockerfile), ("www/index.html", "big")]);
            let row = app.deploy().await;
            let log = world.log(&row.id).await.join("\n");
            assert_eq!(row.state, DeployState::Ready, "{:?} {log}", row.reason);
            all.push(row);
            settle(&world).await;
        }
        assert!(all.len() >= 4, "only {} versions fit", all.len());
        let full = free_mb().await;

        order_due(&world.engine).await.unwrap();
        world.finish().await;

        let done = last(world.cx.db.read(), &server).await.unwrap().unwrap();
        let now = free_mb().await;
        eprintln!(
            "free: {start} MB, {full} MB with {} versions, {now} MB after {done:?}",
            all.len()
        );
        assert_eq!(done.problem, None);
        assert!(now >= 2048 && done.freed_bytes > 100_000_000);
        let images = there(&["images", "--format", "{{.Repository}}:{{.Tag}}"]).unwrap();
        let left: Vec<bool> =
            all.iter().map(|row| images.contains(&image(&app.id, &row.id))).collect();
        let gone = left.iter().filter(|there| !**there).count();
        // Only as many as it needed, and the oldest ones.
        assert_eq!(gone, done.versions as usize);
        assert!(gone >= 1 && gone <= all.len() - 2, "{left:?}");
        assert!(left.iter().skip(gone).all(|there| *there), "{left:?}");
        assert!(images.contains("somebody/else:1"));
        there(&["volume", "inspect", "important"]).unwrap();
        let running = there(&["ps", "--format", "{{.Names}}"]).unwrap();
        assert!(running.contains(&all.last().unwrap().id));
        assert!(others.iter().all(|row| has(&image(&here.id, &row.id))));
        assert_eq!(world.told_of("disk.cleaned").await.len(), 1);

        there(&["volume", "rm", "important"]).ok();
        there(&["rmi", "somebody/else:1"]).ok();
        there(&["rm", "-fv", &caddy, &all.last().unwrap().id]).ok();
        for row in &all {
            there(&["rm", "-f", &row.id]).ok();
            there(&["rmi", "-f", &image(&app.id, &row.id)]).ok();
        }
        there(&["network", "rm", &format!("podnest-{}", world.environment), &network]).ok();
    });
}
