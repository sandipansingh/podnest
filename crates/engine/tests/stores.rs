//! Env vars that come from a secret store. They need Docker.

mod world;

use std::time::{Duration, Instant};

use podnest_actions::areas::{
    compose::{CreateCompose, Stack},
    deploys::{CancelDeploy, CreateDeploy, Rollback, hidden_of_deploy, hidden_of_service},
    env_vars::{CreateEnvVar, FromStore},
};
use podnest_core::new_id;
use podnest_db::{
    entities::{connections, deploys, services},
    kinds::{ConnectionKind, DeployState, ScopeType},
    sea_orm::{ActiveValue::Set, EntityTrait},
};
use serde_json::json;
use tokio::time::sleep;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};
use world::{World, run};

/// Shows its env var to visitors, and says it in its log.
const SHOWS: &str = "FROM busybox:1.37\nCMD mkdir /www; echo \"$API_KEY\" > /www/index.html; \
                     echo \"key $API_KEY\"; httpd -f -h /www -p $PORT\n";

struct Vault {
    server: MockServer,
    connection: String,
}

impl Vault {
    async fn new(world: &World) -> Self {
        let server = MockServer::start().await;
        // By hand, because no person may enter an address on Podnest's own server.
        let id = new_id("con");
        let fields = json!({ "url": server.uri(), "token": "vault-token" }).to_string();
        let sealed = world.cx.secrets.seal(fields.as_bytes(), &format!("connections:{id}"));
        let row = connections::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(world.team.id.clone()),
            kind: Set(ConnectionKind::Secrets),
            provider: Set("vault".into()),
            name: Set("Safe".into()),
            settings_sealed: Set(sealed.unwrap().into()),
            status: Set("ok".into()),
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        Self { connection: id, server }
    }

    async fn answers(&self, answer: ResponseTemplate) {
        self.server.reset().await;
        Mock::given(path("/v1/secret/data/shop/live"))
            .respond_with(answer)
            .mount(&self.server)
            .await;
    }

    async fn holds(&self, value: &str) {
        let data = json!({ "data": { "data": { "KEY": value } } });
        self.answers(ResponseTemplate::new(200).set_body_json(data)).await;
    }

    fn var(&self, scope: ScopeType, id: &str, name: &str) -> CreateEnvVar {
        let path = "shop/live#KEY".into();
        let store = FromStore { connection_id: self.connection.clone(), path };
        CreateEnvVar::from_store(scope, id, name, store)
    }

    async fn asked(&self) -> usize {
        self.server.received_requests().await.unwrap().len()
    }
}

fn shown(text: &str) -> (u16, String) {
    (200, format!("{text}\n"))
}

#[test]
fn an_app_gets_the_value_of_each_deploy() {
    run(async {
        let world = World::new().await;
        let vault = Vault::new(&world).await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", SHOWS)]);
        world.act(vault.var(ScopeType::Service, &app.id, "API_KEY")).await;
        // The same place under a second name is asked for once.
        world.act(vault.var(ScopeType::Environment, &world.environment, "SAME_KEY")).await;

        vault.holds("first-value-1").await;
        let first = app.deploy().await;
        assert_eq!((first.state, first.reason.as_deref()), (DeployState::Ready, None));
        assert_eq!(app.visit("/").await, shown("first-value-1"));
        assert_eq!(vault.asked().await, 1);
        let hidden = hidden_of_deploy(&world.cx, &first.id).await.unwrap();
        assert_eq!(hidden.hide("key first-value-1"), "key ***");
        assert!(!world.log(&first.id).await.join("\n").contains("first-value-1"));

        vault.holds("second-value-2").await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(app.visit("/").await, shown("second-value-2"));

        // Whatever is wrong with the store, the version before goes on.
        let live = app.live().await;
        let nothing = json!({ "data": { "data": { "OTHER": "third-value-3" } } });
        for (answer, word) in [
            (ResponseTemplate::new(500), "500"),
            (ResponseTemplate::new(403), "refused"),
            (ResponseTemplate::new(200).set_body_json(nothing), "not found"),
        ] {
            vault.answers(answer).await;
            let failed = app.deploy().await;
            let reason = failed.reason.unwrap();
            assert_eq!(failed.state, DeployState::Failed, "{reason}");
            for word in ["_KEY", "Safe", "shop/live#KEY", word] {
                assert!(reason.contains(word), "{word}: {reason}");
            }
            assert!(!reason.contains("value-") && !reason.contains("vault-token"), "{reason}");
            assert_eq!(
                (app.live().await, app.visit("/").await),
                (live.clone(), shown("second-value-2"))
            );
        }

        // An earlier version has its own value and does not need the store.
        let before = vault.asked().await;
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, shown("first-value-1"));
        assert_eq!(vault.asked().await, before);
    });
}

#[test]
fn a_value_can_use_others() {
    run(async {
        let world = World::new().await;
        let vault = Vault::new(&world).await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", SHOWS)]);
        vault.holds("first-value-1 ${{REGION}}").await;
        world.act(vault.var(ScopeType::Environment, &world.environment, "KEY")).await;
        let typed = "${{REGION}}: ${{KEY}} ${REGION}";
        let mut var = CreateEnvVar::new(ScopeType::Service, &app.id, "API_KEY", typed.into());
        var.secret = false;
        world.act(var).await;

        // The reason says what to do.
        let failed = app.deploy().await;
        assert_eq!(failed.state, DeployState::Failed);
        let reason = failed.reason.unwrap();
        assert!(reason.contains("API_KEY uses ${{REGION}}, but"), "{reason}");

        let mut region = CreateEnvVar::new(ScopeType::Service, &app.id, "REGION", "europe".into());
        region.secret = false;
        world.act(region).await;
        let first = app.deploy().await;
        assert_eq!((first.state, first.reason.as_deref()), (DeployState::Ready, None));
        // What a store gives is not read again.
        let text = "europe: first-value-1 ${{REGION}} ${REGION}";
        assert_eq!(app.visit("/").await, shown(text));
        let hidden = hidden_of_deploy(&world.cx, &first.id).await.unwrap();
        assert_eq!(hidden.hide(text), "***");
    });
}

#[test]
fn a_store_that_does_not_answer_can_be_given_up() {
    run(async {
        let world = World::new().await;
        let vault = Vault::new(&world).await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", SHOWS)]);
        world.act(vault.var(ScopeType::Service, &app.id, "API_KEY")).await;
        vault.answers(ResponseTemplate::new(200).set_delay(Duration::from_secs(25))).await;
        let id = app.queue().await;
        let start = Instant::now();
        let cancel = async {
            while vault.asked().await == 0 {
                sleep(Duration::from_millis(50)).await;
            }
            world.act(CancelDeploy { id: id.clone() }).await;
        };
        tokio::join!(world.finish(), cancel);
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
        assert_eq!(world.deploy(&id).await.state, DeployState::Canceled);
    });
}

#[test]
fn a_compose_project_gets_it_too() {
    run(async {
        let world = World::new().await;
        let vault = Vault::new(&world).await;
        let file = "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    environment:\n      KEY: \
                    ${API_KEY}\n    command: sh -c 'mkdir /www; echo \"$$KEY\" > \
                    /www/index.html; httpd -f -h /www -p 80'\n";
        let stack = Stack::new(file);
        let id = world.act(CreateCompose::new(&world.environment, "stack", stack)).await.id;
        world.remember_images(&id);
        world.act(vault.var(ScopeType::Service, &id, "API_KEY")).await;
        let deploy = async || {
            let id = world.act(CreateDeploy::new(&id, None)).await.id;
            world.finish().await;
            world.deploy(&id).await
        };

        vault.holds("first-value-1").await;
        let first: deploys::Model = deploy().await;
        assert_eq!((first.state, first.reason.as_deref()), (DeployState::Ready, None));
        let visit = async || world.visit("stack.apps.test", "/").await.unwrap();
        assert_eq!(visit().await, shown("first-value-1"));
        let hidden = hidden_of_service(&world.cx, &id).await.unwrap();
        assert_eq!(hidden.hide("key first-value-1"), "key ***");

        vault.answers(ResponseTemplate::new(500)).await;
        assert_eq!(deploy().await.state, DeployState::Failed);
        assert_eq!(visit().await, shown("first-value-1"));
        let row = services::Entity::find_by_id(&id).one(world.cx.db.read()).await.unwrap();
        assert_eq!(row.unwrap().live_deploy_id, Some(first.id));
        // Also after a try that failed.
        let hidden = hidden_of_service(&world.cx, &id).await.unwrap();
        assert_eq!(hidden.hide("key first-value-1"), "key ***");
    });
}
