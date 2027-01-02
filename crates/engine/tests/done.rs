//! What `docs/design.md` promises under "Done means" about deploys. They need Docker.
//!
//! | Promise | Test |
//! |---|---|
//! | 1. Sample apps with no settings | here, by hand |
//! | 2. 20 deploys under constant traffic | here |
//! | 3. Broken apps never go live | `a_broken_app_never_goes_live` in `deploy.rs` |
//! | 4. Back within 15 seconds | here, by hand |
//! | 5. Podnest is killed, sites stay | `tests/e2e/first_deploy.rs` |
//! | 6. `engine` is killed during a deploy | `tests/e2e/first_deploy.rs` |
//! | 10. Ready-made apps with 1 GB, and a build that needs too much memory | here, by hand |
//! | 13. A full disk | here, by hand |

mod world;

use std::{
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::areas::deploys::Rollback;
use podnest_db::{Db, kinds::DeployState};
use tokio::{
    task::JoinHandle,
    time::{interval, sleep},
};
use world::{SITE, World, git, run, runs};

/// People who open a site 50 times a second.
struct Visitors {
    stop: Arc<AtomicBool>,
    seen: JoinHandle<Vec<Result<String, String>>>,
}

impl Visitors {
    fn start(world: &World, host: &str) -> Self {
        let (browser, site) = world.browser(host).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let seen = tokio::spawn(async move {
            let mut visits = vec![];
            let mut next = interval(Duration::from_millis(20));
            while !stopped.load(Ordering::Relaxed) {
                next.tick().await;
                let request = browser.get(&site);
                visits.push(tokio::spawn(async move {
                    let answer = request.send().await.map_err(|error| format!("{error:?}"))?;
                    let status = answer.status();
                    let text = answer.text().await.map_err(|error| format!("{error:?}"))?;
                    if status == 200 { Ok(text) } else { Err(format!("{status} {text}")) }
                }));
            }
            let mut seen = vec![];
            for visit in visits {
                seen.push(visit.await.unwrap());
            }
            seen
        });
        Self { stop, seen }
    }

    /// Everybody got a page. Gives back the last one.
    async fn stop(self) -> String {
        self.stop.store(true, Ordering::Relaxed);
        let seen = self.seen.await.unwrap();
        let failed: Vec<_> = seen.iter().filter_map(|page| page.as_ref().err()).collect();
        eprintln!("{} visits, {} failed", seen.len(), failed.len());
        assert!(failed.is_empty(), "{failed:?}");
        assert!(seen.len() > 50, "only {} visits", seen.len());
        seen.into_iter().last().unwrap().unwrap()
    }
}

#[test]
fn twenty_deploys_in_a_row_lose_no_visit() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        // The web server in it does not listen to a normal stop, which would take 10 seconds.
        let site = format!("{SITE}STOPSIGNAL SIGKILL\n");
        let push = |number: usize| {
            app.push(&[("Dockerfile", &site), ("www/index.html", &format!("version {number}"))])
        };
        push(0);
        app.deploy().await;
        let visitors = Visitors::start(&world, "shop.apps.test");
        for number in 1..=20 {
            push(number);
            let deploy = app.deploy().await;
            assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
            // The one before it goes to sleep, also while people are there.
            world.team.clock.advance(Duration::from_secs(31));
        }
        sleep(Duration::from_secs(1)).await;
        assert_eq!(visitors.stop().await, "version 20");
    });
}

#[test]
#[ignore = "downloads several GB from ghcr.io and Docker Hub"]
fn the_sample_apps_go_live_and_come_back_in_time() {
    run(async {
        let world = World::new().await;
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
        for name in ["dockerfile", "go", "nextjs", "node", "php", "python", "vite"] {
            let app = world.app(name).await;
            let from = format!("{}/.", samples.join(name).display());
            let copied = Command::new("cp").arg("-r").arg(from).arg(&app.folder).status();
            assert!(copied.unwrap().success());
            git(&app.folder, &["add", "-A"]);
            git(&app.folder, &["commit", "-qm", "sample"]);
            let start = Instant::now();
            let first = app.deploy().await;
            let log = world.log(&first.id).await.join("\n");
            assert_eq!(first.state, DeployState::Ready, "{name}: {:?}\n{log}", first.reason);
            eprintln!("{name}: live after {:?}", start.elapsed());
            let hello = async || {
                let (status, mut page) = app.visit("/").await;
                // This page is drawn in the browser, so its text is in the script it loads.
                if name == "vite" {
                    let script = page.split_once("src=\"").unwrap().1.split_once('"').unwrap().0;
                    page = app.visit(script).await.1;
                }
                assert!(status == 200 && page.contains("Hello from Podnest"), "{name}: {page}");
            };
            hello().await;

            let second = app.deploy().await;
            assert_eq!(second.state, DeployState::Ready, "{name}: {:?}", second.reason);
            world.team.clock.advance(Duration::from_secs(31));
            world.finish().await;
            assert_eq!(runs(&first.id), Some(false));
            let start = Instant::now();
            world.act(Rollback { deploy_id: first.id.clone() }).await;
            world.finish().await;
            hello().await;
            assert_eq!(app.live().await, Some(first.id));
            eprintln!("{name}: back after {:?}", start.elapsed());
            assert!(start.elapsed() < Duration::from_secs(15), "{name}: {:?}", start.elapsed());
        }
    });
}

/// `PODNEST_TEST_IMAGES` names them. Run it, Docker and all containers in one memory cgroup of 1 GB.
#[test]
#[ignore = "needs images of apps: PODNEST_TEST_IMAGES"]
fn ready_made_apps_deploy_switch_and_come_back() {
    run(async {
        let world = World::new().await;
        let images = std::env::var("PODNEST_TEST_IMAGES").unwrap();
        let mut apps = vec![];
        for (number, image) in images.split(' ').enumerate() {
            let name = format!("app{number}");
            let app = world.image_app(&name, image).await;
            let first = app.deploy().await;
            assert_eq!(first.state, DeployState::Ready, "{image}: {:?}", first.reason);
            apps.push((name, app, first.id));
        }
        // All of them stay up while each one gets a new version and goes back.
        let everybody: Vec<_> = apps
            .iter()
            .map(|(name, ..)| Visitors::start(&world, &format!("{name}.apps.test")))
            .collect();
        for (name, app, first) in &apps {
            let second = app.deploy().await;
            assert_eq!(second.state, DeployState::Ready, "{name}: {:?}", second.reason);
            assert_eq!(app.live().await, Some(second.id));
            world.team.clock.advance(Duration::from_secs(31));
            world.finish().await;
            world.act(Rollback { deploy_id: first.clone() }).await;
            world.finish().await;
            assert_eq!(app.live().await.as_ref(), Some(first));
        }
        for visitors in everybody {
            visitors.stop().await;
        }
    });
}

#[test]
#[ignore = "fills half of the server's memory"]
fn a_build_without_enough_memory_leaves_the_site_alone() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        app.deploy().await;
        let visitors = Visitors::start(&world, "shop.apps.test");
        let eats = "FROM busybox:1.37\nRUN awk 'BEGIN { while (1) all[++n] = sprintf(\"%999999s\", n) }'\n";
        app.push(&[("Dockerfile", eats)]);
        let greedy = app.deploy().await;
        assert_eq!(greedy.state, DeployState::Failed);
        let reason = greedy.reason.unwrap();
        assert!(reason.contains("memory"), "{reason}");
        assert_eq!(visitors.stop().await, "version one");
        // The next build works again.
        app.push_text("version two");
        let next = app.deploy().await;
        assert_eq!(next.state, DeployState::Ready, "{:?}", next.reason);
    });
}

/// `PODNEST_TEST_SMALL_DISK` is a folder on a disk of its own with a bit more than 2 GB, such as
/// `mount -t tmpfs -o size=2100m tmpfs <folder>`.
#[test]
#[ignore = "needs a small disk: PODNEST_TEST_SMALL_DISK"]
fn a_full_disk_stops_builds_and_nothing_else() {
    run(async {
        let disk = std::env::var("PODNEST_TEST_SMALL_DISK").unwrap();
        let folder = tempfile::tempdir_in(disk).unwrap();
        let url = format!("sqlite://{}/podnest.db", folder.path().display());
        let mut world = World::on(Db::connect(&url).await.unwrap()).await;
        world.config.data_dir = folder.path().to_owned();
        world.restart_engine();
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        app.push_text("version two");
        assert_eq!(app.deploy().await.state, DeployState::Ready);

        let visitors = Visitors::start(&world, "shop.apps.test");
        std::fs::write(folder.path().join("large"), vec![1; 200 * 1024 * 1024]).unwrap();
        app.push_text("version three");
        let files = world.upload_app("files").await;
        for refused in [app.deploy().await, files.upload(b"x").await] {
            assert_eq!(refused.state, DeployState::Failed);
            let reason = refused.reason.unwrap();
            assert!(reason.contains("disk"), "{reason}");
        }
        // Podnest itself goes on: it saves changes, and going back needs no room.
        app.env("COLOR", "red").await;
        world.act(Rollback { deploy_id: one.id }).await;
        world.finish().await;
        assert_eq!(visitors.stop().await, "version one");

        std::fs::remove_file(folder.path().join("large")).unwrap();
        assert_eq!(app.deploy().await.state, DeployState::Ready);
    });
}
