//! What happens when an app takes much disk space, with a stand-in for Docker.

mod monitoring_common;

use std::{sync::Arc, time::Duration};

use monitoring_common::Install;
use podnest_actions::{
    Actor, Cx, Features, Registry,
    areas::{
        deploys::{StartApp, is_stopped},
        disk::{self, MB, Measured, WatchDisk, Watched},
        services::DeleteService,
    },
    run,
};
use podnest_core::{Clock, SecretBox, TestClock};
use podnest_db::{Db, entities::services, sea_orm::EntityTrait, testing::both};
use podnest_engine::{
    host::SpaceUsed,
    monitoring::{Watch, space},
    routes::Tls,
};

const TEN_MINUTES: u64 = 10;

struct World {
    install: Install,
    cx: Cx,
    /// The time at which people change something.
    cx_clock: Arc<TestClock>,
}

impl World {
    async fn new(db: Db) -> Self {
        let install = Install::new(db).await;
        let folder = tempfile::tempdir().unwrap();
        let cx_clock = Arc::new(TestClock::new(install.clock.now_ms()));
        let cx = Cx {
            db: install.db.clone(),
            secrets: Arc::new(SecretBox::load_or_create(&folder.path().join("key")).unwrap()),
            clock: cx_clock.clone(),
            registry: Arc::new(Registry::collect()),
            features: Features::all_on(),
        };
        Self { install, cx, cx_clock }
    }

    async fn choose(&self, alert_mb: Option<i64>, stop_app: bool) {
        self.change(Some(Watched { alert_mb, stop_app })).await;
    }

    async fn change(&self, watched: Option<Watched>) {
        let action = WatchDisk { service_id: self.install.service_id.clone(), watched };
        run(&self.cx, &Actor::system("test"), action).await.unwrap();
    }

    fn uses(&self, mb: u64) {
        // Half of it in a volume.
        *self.install.host.space.lock().unwrap() = Some(SpaceUsed {
            container_bytes: mb * MB / 2,
            volumes: [("vol_a".into(), mb * MB / 2)].into(),
        });
    }

    async fn look(&self, minutes: u64) {
        self.install.clock.advance(Duration::from_secs(60 * minutes));
        let watch = Watch {
            db: &self.install.db,
            clock: &self.install.clock,
            hosts: &self.install,
            tls: Tls::Off,
            apps_domain: None,
            dashboard_domain: None,
        };
        space::check(&watch, &self.cx).await.unwrap();
    }

    async fn uses_then(&self, mb: u64) -> Vec<String> {
        self.uses(mb);
        self.look(TEN_MINUTES).await;
        self.news().await
    }

    /// The events since the last question.
    async fn news(&self) -> Vec<String> {
        self.install.work().await;
        let events = self.install.events().await;
        monitoring_common::answer(&self.install.webhook, 204).await;
        events
    }

    fn counts(&self) -> usize {
        self.install.host.counted.lock().unwrap().len()
    }

    async fn measured(&self) -> Option<Measured> {
        disk::measured(self.install.db.read(), &self.install.service_id).await.unwrap()
    }

    async fn stopped(&self) -> bool {
        is_stopped(self.install.db.read(), &self.install.service_id).await.unwrap()
    }

    async fn start(&self) {
        let id = self.install.service_id.clone();
        run(&self.cx, &Actor::system("test"), StartApp { id }).await.unwrap();
    }
}

#[tokio::test]
async fn nothing_is_counted_until_a_person_asks_for_it() {
    both(async |db| {
        let world = World::new(db).await;
        world.uses(100);
        world.look(TEN_MINUTES).await;
        assert_eq!((world.counts(), world.measured().await), (0, None));

        world.choose(None, false).await;
        world.look(1).await;
        assert_eq!(world.measured().await.unwrap().total(), 100 * MB);
        // Only now and then.
        world.look(5).await;
        assert_eq!(world.counts(), 1);
        world.look(5).await;
        assert_eq!(world.counts(), 2);
        assert!(world.news().await.is_empty(), "nobody chose a size");

        world.change(None).await;
        world.look(TEN_MINUTES).await;
        assert_eq!((world.counts(), world.measured().await.unwrap().at), (2, None));
    })
    .await;
}

#[tokio::test]
async fn a_team_hears_once_before_the_size_and_once_at_it() {
    both(async |db| {
        let world = World::new(db).await;
        world.choose(Some(1000), false).await;
        assert!(world.uses_then(790).await.is_empty());
        assert_eq!(world.uses_then(800).await, ["app.disk_almost"]);
        assert!(world.uses_then(780).await.is_empty());
        assert!(world.uses_then(900).await.is_empty());
        assert_eq!(world.uses_then(1000).await, ["app.disk_reached"]);
        assert!(world.uses_then(960).await.is_empty());
        assert!(world.uses_then(2000).await.is_empty());
        assert!(!world.stopped().await, "nobody chose that");
        assert_eq!(world.uses_then(100).await, ["app.disk_ok"]);
        assert_eq!(world.uses_then(850).await, ["app.disk_almost"]);
        assert_eq!(world.uses_then(740).await, ["app.disk_ok"]);
        assert!(world.uses_then(740).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_app_is_only_stopped_if_a_person_chose_that() {
    both(async |db| {
        let world = World::new(db).await;
        world.choose(Some(1000), true).await;
        assert_eq!(world.uses_then(999).await, ["app.disk_almost"]);
        assert!(!world.stopped().await);
        assert_eq!(world.uses_then(1000).await, ["app.disk_stopped"]);
        assert!(world.stopped().await);
        assert!(world.uses_then(1000).await.is_empty());

        // Whoever starts it again has an hour to make room.
        world.start().await;
        assert!(world.uses_then(1000).await.is_empty());
        world.look(50).await;
        assert!(!world.stopped().await);
        world.look(TEN_MINUTES).await;
        assert!(world.stopped().await);
        assert_eq!(world.news().await, ["app.disk_stopped"]);
    })
    .await;
}

#[tokio::test]
async fn an_old_number_stops_nothing() {
    both(async |db| {
        let world = World::new(db).await;
        world.choose(None, false).await;
        world.uses_then(2000).await;
        *world.install.host.space.lock().unwrap() = None;
        world.choose(Some(1000), true).await;
        world.look(TEN_MINUTES).await;
        assert!(!world.stopped().await && world.news().await.is_empty());
        let measured = world.measured().await.unwrap();
        assert_eq!(measured.problem.as_deref(), Some("Too many files."));
        assert_eq!(measured.total(), 2000 * MB, "the last good number stays");
        assert!(measured.at.unwrap() < measured.tried_at);
    })
    .await;
}

#[tokio::test]
async fn a_lost_server_or_a_deleted_app_is_left_alone() {
    both(async |db| {
        let world = World::new(db).await;
        world.choose(Some(1000), true).await;
        world.install.set_server("offline").await;
        world.uses_then(5000).await;
        assert_eq!(world.counts(), 0);
        world.install.set_server("online").await;
        let id = world.install.service_id.clone();
        run(&world.cx, &Actor::system("test"), DeleteService { id: id.clone() }).await.unwrap();
        world.uses_then(5000).await;
        assert_eq!(world.counts(), 0);
        assert!(
            services::Entity::find_by_id(id).one(world.install.db.read()).await.unwrap().is_some()
        );
    })
    .await;
}

#[tokio::test]
async fn whoever_changes_the_setting_again_and_again_does_not_keep_the_disk_busy() {
    both(async |db| {
        let world = World::new(db).await;
        world.uses(100);
        world.choose(None, false).await;
        world.look(1).await;
        let tx = world.install.db.begin_write().await.unwrap();
        // The next one after 20 minutes.
        let slow = Measured { took_ms: 60_000, ..world.measured().await.unwrap() };
        disk::save_measured(&tx, &world.install.service_id, &slow).await.unwrap();
        tx.commit().await.unwrap();

        world.cx_clock.advance(Duration::from_secs(120));
        world.choose(Some(1000), false).await;
        world.look(5).await;
        assert_eq!(world.counts(), 1);
        world.change(None).await;
        world.choose(None, false).await;
        world.look(5).await;
        assert_eq!(world.counts(), 1, "off and on again changes nothing");
        world.look(10).await;
        assert_eq!(world.counts(), 2);

        // A quick count does not let anybody wait.
        world.cx_clock.advance(Duration::from_secs(60 * 30));
        world.choose(Some(1000), false).await;
        world.look(1).await;
        assert_eq!(world.counts(), 3);
    })
    .await;
}

#[tokio::test]
async fn a_change_during_a_count_does_not_make_podnest_forget_the_count() {
    both(async |db| {
        let world = World::new(db).await;
        world.uses(100);
        world.choose(None, false).await;
        let held = world.install.host.counting.lock().await;
        let change = async {
            while world.counts() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            world.change(None).await;
            drop(held);
        };
        tokio::join!(world.look(1), change);
        let last = world.measured().await.unwrap();
        assert_eq!((last.tried_at, last.at), (world.install.clock.now_ms(), None));
    })
    .await;
}
