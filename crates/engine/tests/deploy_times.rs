//! Deploys that wait for a time, with a real engine that starts again meanwhile. These need Docker.

mod world;

use std::{net::TcpListener, time::Duration};

use podnest_actions::{
    Outcome,
    areas::{
        deploy_times::{DeployTimes, PlanDeploy, QuietTime, SetDeployTimes, held, planned},
        deploys::Rollback,
        ports::{self, PortProtocol, SetPorts, WantedPort},
        self_heal::SetSelfHeal,
    },
    run as act,
};
use podnest_db::{kinds::DeployState, testing::both};
use podnest_engine::{repair::repair, self_heal::look};
use world::{World, docker, run};

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;

/// Every day from 09:00 until 17:00, where it is always the same time of the day as in the test.
async fn quiet_around_now(world: &World, service_id: &str) {
    // The clock of the test starts at the real time, so it is moved to 10:00 first.
    let into_day = world.cx.clock.now_ms().rem_euclid(24 * HOUR);
    pass(world, (34 * HOUR - into_day) % (24 * HOUR));
    let quiet =
        QuietTime { days: (1..=7).collect(), from: "09:00".to_owned(), until: "17:00".to_owned() };
    let times = DeployTimes { time_zone: "UTC".to_owned(), quiet: vec![quiet] };
    world.act(SetDeployTimes { service_id: service_id.to_owned(), times: Some(times) }).await;
}

fn pass(world: &World, ms: i64) {
    world.team.clock.advance(Duration::from_millis(ms as u64));
}

#[test]
fn a_deploy_waits_over_a_restart_and_going_back_does_not() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let (id, one, two, three) = {
            let app = world.app("shop").await;
            app.push_text("version one");
            let one = app.deploy().await;
            app.push_text("version two");
            let two = app.deploy().await;
            assert_eq!(app.visit("/").await.1, "version two");

            quiet_around_now(&world, &app.id).await;
            app.push_text("version three");
            let three = app.deploy().await;
            assert_eq!(three.state, DeployState::Queued);
            assert_eq!(app.visit("/").await.1, "version two");
            (app.id.clone(), one, two, three)
        };

        world.restart_engine();
        world.finish().await;
        assert_eq!(world.deploy(&three.id).await.state, DeployState::Queued);
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(world.service(&id).await.live_deploy_id.as_ref(), Some(&one.id));
        world.act(Rollback { deploy_id: two.id.clone() }).await;
        world.finish().await;

        let starts_at = held(world.cx.db.read(), &id).await.unwrap().unwrap().starts_at;
        assert_eq!(starts_at.rem_euclid(24 * HOUR), 17 * HOUR);
        pass(&world, starts_at - world.cx.clock.now_ms());
        world.restart_engine();
        world.finish().await;
        let three = world.deploy(&three.id).await;
        assert_eq!((three.state, three.reason), (DeployState::Ready, None));
        // Somebody went back, so new versions wait until automatic deploys go on.
        assert_eq!(world.service(&id).await.live_deploy_id, Some(two.id));
    }));
}

/// The wait can take a whole weekend, and the version that is live must not suffer from it.
#[test]
fn the_ports_of_an_app_are_repaired_while_a_deploy_waits() {
    run(async {
        let world = World::new().await;
        let app = world.app("game").await;
        app.push(&[(
            "Dockerfile",
            "FROM busybox:1.37\nRUN echo hello > /index.html\n\
             CMD httpd -p 7000 -h / & exec httpd -f -p $PORT -h /\n",
        )]);
        let live = app.deploy().await;
        assert_eq!(live.state, DeployState::Ready, "{:?}", live.reason);
        let taken = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let wanted = WantedPort {
            container: 7000,
            server: Some(port),
            protocol: PortProtocol::Tcp,
            ..Default::default()
        };
        world.act(SetPorts { service_id: app.id.clone(), ports: vec![wanted] }).await;
        world.finish().await;
        let problem = async || ports::problem(world.cx.db.read(), &app.id).await.unwrap();
        assert!(problem().await.is_some());

        quiet_around_now(&world, &app.id).await;
        assert_eq!(app.deploy().await.state, DeployState::Queued);
        drop(taken);
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(problem().await, None);
        assert!(docker(&["port", &live.id]).contains(&port.to_string()));
        assert!(held(world.cx.db.read(), &app.id).await.unwrap().is_some());
    });
}

#[test]
fn an_app_that_hangs_is_restarted_while_a_deploy_waits() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let live = app.deploy().await.id;
        world.act(SetSelfHeal { service_id: app.id.clone(), on: true }).await;
        quiet_around_now(&world, &app.id).await;
        assert_eq!(app.deploy().await.state, DeployState::Queued);
        let started = || docker(&["inspect", "-f", "{{.State.StartedAt}}", &live]);
        let minutes = async |count: u32| {
            for _ in 0..count {
                pass(&world, MINUTE);
                look(&world.engine).await.unwrap();
                world.finish().await;
            }
        };
        minutes(1).await;
        let before = started();
        docker(&["kill", "-s", "STOP", &live]);
        minutes(3).await;
        assert_ne!(started(), before);
        assert_eq!(app.visit("/").await.1, "version one");
        assert!(held(world.cx.db.read(), &app.id).await.unwrap().is_some());
    });
}

#[test]
fn a_planned_deploy_goes_live_at_its_time_after_a_restart() {
    run(async {
        let mut world = World::new().await;
        let at = world.cx.clock.now_ms() + HOUR;
        let id = {
            let app = world.app("shop").await;
            app.push_text("version one");
            app.deploy().await;
            let plan = PlanDeploy::new(&app.id, at, None, &world.team.owner);
            let done = act(&world.cx, &world.team.owner, plan).await.unwrap();
            assert!(matches!(done, Outcome::Done { .. }));
            // It takes the newest version of its time.
            app.push_text("version two");
            app.id.clone()
        };
        let live = world.service(&id).await.live_deploy_id;
        pass(&world, HOUR - MINUTE);
        world.restart_engine();
        world.finish().await;
        assert_eq!(world.service(&id).await.live_deploy_id, live);

        pass(&world, MINUTE);
        world.restart_engine();
        world.finish().await;
        assert!(planned(world.cx.db.read(), &id).await.unwrap().is_none());
        assert_ne!(world.service(&id).await.live_deploy_id, live);
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "version two");
    });
}
