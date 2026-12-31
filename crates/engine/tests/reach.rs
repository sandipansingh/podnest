//! Apps that no visitor can open: those that open no port, and those for other apps only.

mod world;

use std::time::Instant;

use podnest_actions::{areas::deploys::Rollback, preview};
use podnest_db::{entities::deploys::Model, kinds::DeployState, testing::both};
use serde_json::json;
use world::{World, docker, run, runs};

/// An app that runs this command.
fn runs_only(command: &str) -> String {
    format!("FROM busybox:1.37\nCMD {command}\n")
}

/// The reason of a deploy that must have failed at its check.
fn refused(deploy: Model) -> String {
    let reason = deploy.reason.unwrap_or_default();
    assert_eq!(deploy.state, DeployState::Failed, "{reason}");
    assert_eq!(deploy.failed_step, Some(DeployState::Checking), "{reason}");
    assert_eq!(runs(&deploy.id), None, "it was left behind");
    reason
}

fn is_live(deploy: &Model) {
    assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
    assert_eq!(runs(&deploy.id), Some(true));
}

#[test]
fn a_worker_goes_live_without_a_port_or_an_address() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("worker").await;
        app.set("reach", json!("nobody")).await;
        let work = |word: &str| {
            runs_only(&format!("echo {word} port=$PORT. url=$PODNEST_URL.; sleep 600"))
        };
        app.push(&[("Dockerfile", &work("one"))]);
        let first = app.deploy().await;
        is_live(&first);
        assert_eq!(app.live().await.as_deref(), Some(&*first.id));
        assert_eq!(docker(&["logs", &first.id]), "one port=. url=.");
        assert!(app.visit_error().await);
        assert!(!world.caddy_config().contains(&first.id), "Caddy knows it");

        // Two versions would do the same work twice, so the old one does not stay for a while.
        app.push(&[("Dockerfile", &work("two"))]);
        let second = app.deploy().await;
        is_live(&second);
        assert_ne!(runs(&first.id), Some(true));
    }));
}

#[test]
fn a_worker_that_does_not_keep_running_never_goes_live() {
    run(async {
        let world = World::new().await;
        let app = world.app("worker").await;
        app.set("reach", json!("nobody")).await;
        app.push(&[("Dockerfile", &runs_only("sleep 600"))]);
        let good = app.deploy().await;
        is_live(&good);

        for (command, words) in [
            ("echo no queue; exit 3", &["stopped", "3", "no queue"][..]),
            // It looks fine at first.
            ("sleep 4; echo lost the queue; exit 1", &["stopped", "lost the queue"]),
            ("echo all done", &["must keep running", "scheduled job"]),
        ] {
            app.push(&[("Dockerfile", &runs_only(command))]);
            let start = Instant::now();
            let reason = refused(app.deploy().await);
            assert!(words.iter().all(|word| reason.contains(word)), "{command}: {reason}");
            assert!(start.elapsed().as_secs() < 100, "{command}: {:?}", start.elapsed());
            assert_eq!(app.live().await.as_deref(), Some(&*good.id));
            assert_eq!(runs(&good.id), Some(true), "{command}");
        }
    });
}

#[test]
fn only_apps_beside_it_reach_a_private_app() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let (shop, api) = (world.app("shop").await, world.app("api").await);
        api.set("reach", json!("private")).await;
        shop.push_text("the shop");
        api.push_text("the api");
        let (front, back) = (shop.deploy().await, api.deploy().await);
        is_live(&back);

        let from_shop = || docker(&["exec", &front.id, "wget", "-qO-", "http://api:8080"]);
        assert_eq!(from_shop(), "the api");
        assert!(api.visit_error().await);
        let own = format!("api-{}.apps.test", back.url_id);
        let answer = world.visit(&own, "/").await;
        assert!(answer.map_or(true, |(status, _)| matches!(status, 404 | 502)));

        // Everyone, and private again, without a deploy. Its own domain closes too.
        api.set("reach", json!("public")).await;
        api.domain("api.test").await;
        world.finish().await;
        assert_eq!(api.visit("/").await, (200, "the api".into()));
        api.set("reach", json!("private")).await;
        world.finish().await;
        assert!(api.visit_error().await);
        let answer = world.visit("api.test", "/").await;
        assert!(answer.map_or(true, |(status, _)| matches!(status, 404 | 502)));
        assert_eq!(from_shop(), "the api");
        assert_eq!(shop.visit("/").await, (200, "the shop".into()));
    }));
}

#[test]
fn a_private_app_may_speak_something_other_than_http() {
    run(async {
        let world = World::new().await;
        let app = world.app("queue").await;
        app.set("reach", json!("private")).await;
        app.set("health_timeout_seconds", json!(6)).await;
        app.push(&[("Dockerfile", &runs_only("while :; do echo hello | nc -l -p $PORT; done"))]);
        is_live(&app.deploy().await);

        app.push(&[("Dockerfile", &runs_only("sleep 600"))]);
        assert!(refused(app.deploy().await).contains("did not open"));
    });
}

#[test]
fn a_version_without_a_port_stays_closed_until_the_next_deploy() {
    run(async {
        let world = World::new().await;
        let app = world.app("later").await;
        app.set("reach", json!("nobody")).await;
        app.push(&[("Dockerfile", &runs_only("sleep 600"))]);
        let worker = app.deploy().await;
        is_live(&worker);
        app.set("reach", json!("public")).await;
        world.finish().await;
        assert!(app.visit_error().await);
        assert!(!world.caddy_config().contains(&worker.id), "Caddy knows it");

        app.push_text("open now");
        is_live(&app.deploy().await);
        assert_eq!(app.visit("/").await, (200, "open now".into()));
        let back = Rollback { deploy_id: worker.id };
        let change = preview(&world.cx, &world.team.owner, back).await.unwrap();
        assert!(change.warnings.iter().any(|text| text.contains("opens no port")), "{change:?}");
    });
}

#[test]
fn a_worker_and_a_private_app_can_have_several_copies() {
    run(async {
        let world = World::new().await;
        let (worker, api) = (world.app("worker").await, world.app("api").await);
        let second = |id: &str| format!("{id}-2");
        worker.set("reach", json!("nobody")).await;
        worker.set("copies", json!(2)).await;
        worker.push(&[("Dockerfile", &runs_only("sleep 600"))]);
        let good = worker.deploy().await;
        is_live(&good);
        assert_eq!(runs(&second(&good.id)), Some(true));

        // Each copy is looked at. This one works only as long as it is the first of its version.
        let alone = "sh -c 'n=$(nslookup worker 127.0.0.11 | grep -c ^Address); \
                     [ $n -gt 4 ] && exit 7; sleep 600'";
        worker.push(&[("Dockerfile", &runs_only(alone))]);
        let bad = worker.deploy().await;
        let reason = bad.reason.unwrap_or_default();
        assert_eq!(bad.state, DeployState::Failed);
        assert!(reason.starts_with("Copy 2: ") && reason.contains("7"), "{reason}");
        assert_eq!((runs(&bad.id), runs(&second(&bad.id))), (None, None));

        // No copy of the version before goes on with the work.
        worker.push(&[("Dockerfile", &runs_only("sleep 601"))]);
        is_live(&worker.deploy().await);
        for old in [good.id.clone(), second(&good.id)] {
            assert_ne!(runs(&old), Some(true));
        }

        // The copies of a private app share its name, and visitors get to none of them.
        api.set("reach", json!("private")).await;
        api.set("copies", json!(2)).await;
        api.push_text("the api");
        let deploy = api.deploy().await;
        is_live(&deploy);
        assert_eq!(runs(&second(&deploy.id)), Some(true));
        let names = docker(&["exec", &deploy.id, "nslookup", "api", "127.0.0.11"]);
        assert_eq!(names.matches("Address").count(), 3, "{names}");
        assert!(api.visit_error().await);
        assert!(!world.caddy_config().contains(&deploy.id), "Caddy knows it");
    });
}
