//! What engine's loop does with monitoring, with a real Docker.

mod machine;
mod world;

use std::time::Duration;

use machine::{Machine, there};
use podnest_actions::areas::{
    notifications::CreateNotificationTarget,
    servers::{AddServer, CheckServer},
    settings::ChangeSettings,
};
use podnest_db::{
    entities::usage_samples,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_engine::work::Every;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
use world::{World, docker, run};

/// Does what is due regularly, without waiting for it.
async fn every(world: &World, name: &str) {
    let every = inventory::iter::<Every>.into_iter().find(|every| every.name == name).unwrap();
    (every.run)(world.engine.clone()).await.unwrap();
}

/// A webhook of the team, and monitoring switched on.
async fn webhook(world: &World) -> MockServer {
    let webhook = MockServer::builder().start().await;
    Mock::given(any()).respond_with(ResponseTemplate::new(204)).mount(&webhook).await;
    let url = [("url".to_owned(), Some(webhook.uri().into()))].into();
    let events = vec!["site.*".to_owned(), "server.*".to_owned()];
    let (team, hook) = (world.team.id.clone(), "webhook".to_owned());
    let target = CreateNotificationTarget::new(team, hook, "Hook".to_owned(), url, events);
    world.act(target).await;
    let values = [("monitoring.enabled".to_owned(), json!(true))].into();
    world.act(ChangeSettings { values }).await;
    webhook
}

/// The titles of the messages that arrived.
async fn titles(webhook: &MockServer) -> Vec<String> {
    let sent = webhook.received_requests().await.unwrap();
    let title = |body: Value| body["title"].as_str().unwrap().to_owned();
    sent.iter().map(|sent| title(sent.body_json().unwrap())).collect()
}

#[test]
fn a_site_that_is_down_is_reported_and_its_usage_is_saved() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        let webhook = webhook(&world).await;
        // `shop.apps.test` has no DNS record, so visitors cannot reach it.
        for _ in 0..2 {
            every(&world, "monitoring").await;
            every(&world, "usage").await;
        }
        world.finish().await;
        assert_eq!(titles(&webhook).await, ["shop is down"]);

        let samples = usage_samples::Entity::find()
            .filter(usage_samples::Column::ServiceId.eq(&app.id))
            .all(world.cx.db.usage())
            .await
            .unwrap();
        // The last reading is kept for the whole program, so the other test may have made the first.
        assert!(samples.last().unwrap().memory_bytes > 0, "{samples:?}");
    });
}

#[test]
fn a_second_server_is_measured_and_reported_when_it_is_lost() {
    run(async {
        let mut world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let (machine, places) = Machine::with_places(folder.path()).await;
        world.restart_with(places.clone());
        let key = machine.login("root").await.private_key;
        let port = machine.port.into();
        let add = AddServer::new(None, "Second", "127.0.0.1", port, "root", Some(key)).unwrap();
        let id = world.act(add).await.id;
        world.act(CheckServer { id: id.clone() }).await;
        world.finish().await;
        let webhook = webhook(&world).await;
        for _ in 0..2 {
            every(&world, "usage").await;
        }
        let samples = usage_samples::Entity::find()
            .filter(usage_samples::Column::ServerId.eq(&id))
            .all(world.cx.db.usage())
            .await
            .unwrap();
        assert_eq!(samples.len(), 1, "{samples:?}");

        docker(&["stop", "-t", "1", &machine.name]);
        for _ in 0..4 {
            every(&world, "servers").await;
            world.team.clock.advance(Duration::from_secs(30));
        }
        every(&world, "monitoring").await;
        world.finish().await;
        assert_eq!(titles(&webhook).await, ["The server Second does not answer"]);

        docker(&["start", &machine.name]);
        machine.wait().await;
        every(&world, "servers").await;
        every(&world, "monitoring").await;
        world.finish().await;
        assert_eq!(titles(&webhook).await[1..], ["The server Second is back"]);
        there(&["rm", "-fv", &places.caddy]).ok();
        there(&["network", "rm", &places.network]).ok();
    });
}
