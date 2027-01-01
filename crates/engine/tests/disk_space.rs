//! An app that fills the disk, with a real Docker.

mod world;

use podnest_actions::areas::{
    deploys::is_stopped,
    disk::{self, MB, WatchDisk, Watched},
    volumes::CreateVolume,
};
use podnest_db::testing::both;
use podnest_engine::{
    monitoring::{Watch, space},
    routes::Tls,
};
use world::{World, docker, run, runs};

/// Writes 3 MB beside its volume and 6 MB into it.
const WRITER: &str = "FROM busybox:1.37\nCOPY . /app\nCMD head -c 3145728 /dev/urandom > /own; \
                      head -c 6291456 /dev/urandom > /srv/uploads/film; \
                      exec httpd -f -p $PORT -h /app/www\n";

async fn look(world: &World) {
    let watch = Watch {
        db: &world.cx.db,
        clock: &*world.cx.clock,
        hosts: &world.engine.servers,
        tls: Tls::Off,
        apps_domain: None,
        dashboard_domain: None,
    };
    space::check(&watch, &world.cx).await.unwrap();
}

#[test]
fn an_app_that_reaches_its_size_is_stopped_and_keeps_its_files() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("films").await;
        app.push(&[("Dockerfile", WRITER), ("www/index.html", "films")]);
        let volume = world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await.id;
        let deploy = app.deploy().await;
        assert_eq!(app.visit("/").await, (200, "films".into()));

        let watch = |watched| WatchDisk { service_id: app.id.clone(), watched: Some(watched) };
        world.act(watch(Watched::default())).await;
        look(&world).await;
        let db = world.cx.db.read();
        let used = disk::measured(db, &app.id).await.unwrap().unwrap();
        assert!((3 * MB..4 * MB).contains(&used.container_bytes), "{used:?}");
        assert!((6 * MB..7 * MB).contains(&used.volumes[&volume]), "{used:?}");
        assert!(!is_stopped(db, &app.id).await.unwrap());

        world.act(watch(Watched { alert_mb: Some(8), stop_app: true })).await;
        look(&world).await;
        world.finish().await;
        assert!(is_stopped(db, &app.id).await.unwrap());
        assert_eq!(runs(&deploy.id), Some(false));
        assert_ne!(app.visit("/").await.0, 200);
        let mount = format!("{volume}:/v:ro");
        let size =
            docker(&["run", "--rm", "-v", &mount, "busybox:1.37", "stat", "-c", "%s", "/v/film"]);
        assert_eq!(size, "6291456");
    }));
}
