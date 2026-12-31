//! What engine's loop does with monitoring, with a real Docker.

mod machine;
mod world;

use std::time::Duration;

use machine::{Machine, there};
use podnest_actions::{
    Action,
    areas::{
        gate::SetLoginGate,
        notifications::CreateNotificationTarget,
        servers::{AddServer, CheckServer},
        settings::ChangeSettings,
        site_rules::ChangeSiteRules,
    },
};
use podnest_db::{
    entities::usage_samples,
    kinds::DeployState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_engine::{
    monitoring::{self, Watch},
    routes::Tls,
    work::Every,
};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
use world::{World, docker, run};

/// The last reading is kept for the whole program, and measuring for one install forgets the servers
/// of all others. So only one test may measure at a time.
static MEASURING: Mutex<()> = Mutex::const_new(());

/// Does what is due regularly, without waiting for it.
async fn every(world: &World, name: &str) {
    let every = inventory::iter::<Every>.into_iter().find(|every| every.name == name).unwrap();
    (every.run)(world.engine.clone()).await.unwrap();
}

/// A webhook of the team, and monitoring switched on.
async fn webhook(world: &World) -> MockServer {
    podnest_integrations::network::allow_this_machine();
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
        let live = app.deploy().await;
        eprintln!("PROBE shop {} {}", app.id, live.id);
        let webhook = webhook(&world).await;
        // `shop.apps.test` has no DNS record, so visitors cannot reach it.
        let measuring = MEASURING.lock().await;
        for _ in 0..2 {
            every(&world, "monitoring").await;
            every(&world, "usage").await;
        }
        drop(measuring);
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

/// Answers with the status in a file, so that a test can break it.
const BREAKABLE: &str = r#"FROM busybox:1.37
RUN echo "200 OK" > /status
CMD ["sh", "-c", "while :; do printf \"HTTP/1.1 $(cat /status)\\r\\nContent-Length: 0\\r\\n\\r\\n\" | nc -l -p $PORT; done"]
"#;

#[test]
fn a_broken_app_behind_the_login_gate_is_noticed() {
    broken_behind(|service_id| SetLoginGate { service_id, on: true });
}

#[test]
fn a_broken_app_that_only_some_addresses_may_visit_is_noticed() {
    broken_behind(|service_id| ChangeSiteRules {
        allow_ips: Some(vec!["10.1.2.3".into()]),
        ..ChangeSiteRules::new(service_id)
    });
}

fn broken_behind<A: Action>(close: impl FnOnce(String) -> A + Send + 'static) {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", BREAKABLE)]);
        let live = app.deploy().await;
        assert_eq!(live.state, DeployState::Ready, "{:?}", live.reason);
        world.act(close(app.id.clone())).await;
        let webhook = webhook(&world).await;
        // Stands in for Caddy, which does not let the check in.
        let gate = MockServer::builder().start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(302)).mount(&gate).await;
        app.domain(&gate.address().to_string()).await;
        let watch = Watch {
            db: &world.cx.db,
            clock: &*world.cx.clock,
            hosts: &world.engine.servers,
            tls: Tls::Off,
            apps_domain: None,
        };
        for _ in 0..2 {
            monitoring::check(&watch).await.unwrap();
        }
        world.finish().await;
        assert!(titles(&webhook).await.is_empty());

        docker(&["exec", &live.id, "sh", "-c", "echo '500 No' > /status"]);
        // One answer may have been written before.
        for _ in 0..3 {
            monitoring::check(&watch).await.unwrap();
        }
        world.finish().await;
        assert_eq!(titles(&webhook).await, ["shop is down"]);

        docker(&["stop", "-t", "0", &live.id]);
        monitoring::check(&watch).await.unwrap();
        world.finish().await;
        assert_eq!(titles(&webhook).await.len(), 1, "it is still down");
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
        let measuring = MEASURING.lock().await;
        for _ in 0..2 {
            every(&world, "usage").await;
        }
        drop(measuring);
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
