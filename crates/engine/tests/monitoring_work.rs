//! What engine's loop does with monitoring, with a real Docker.

mod world;

use podnest_actions::areas::{notifications::CreateNotificationTarget, settings::ChangeSettings};
use podnest_db::{
    entities::usage_samples,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_engine::work::Every;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
use world::{World, run};

/// Does what is due every minute, without waiting for it.
async fn minute(world: &World, name: &str) {
    let every = inventory::iter::<Every>.into_iter().find(|every| every.name == name).unwrap();
    assert_eq!(every.seconds, 60);
    (every.run)(world.engine.clone()).await.unwrap();
}

#[test]
fn a_site_that_is_down_is_reported_and_its_usage_is_saved() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        let webhook = MockServer::builder().start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(204)).mount(&webhook).await;
        let url = [("url".to_owned(), Some(webhook.uri().into()))].into();
        let events = vec!["site.*".to_owned()];
        let (team, hook) = (world.team.id.clone(), "webhook".to_owned());
        let target = CreateNotificationTarget::new(team, hook, "Hook".to_owned(), url, events);
        world.act(target).await;
        let values = [("monitoring.enabled".to_owned(), json!(true))].into();
        world.act(ChangeSettings { values }).await;

        // `shop.apps.test` has no DNS record, so visitors cannot reach it.
        for _ in 0..2 {
            minute(&world, "monitoring").await;
            minute(&world, "usage").await;
        }
        world.finish().await;
        let sent = webhook.received_requests().await.unwrap();
        let sent: Vec<Value> = sent.iter().map(|sent| sent.body_json().unwrap()).collect();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (&sent[0]["event"], &sent[0]["title"]),
            (&json!("site.down"), &json!("shop is down"))
        );

        let samples = usage_samples::Entity::find()
            .filter(usage_samples::Column::ServiceId.eq(&app.id))
            .all(world.cx.db.usage())
            .await
            .unwrap();
        assert_eq!(samples.len(), 1);
        assert!(samples[0].memory_bytes > 0);
    });
}
