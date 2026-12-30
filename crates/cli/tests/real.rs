//! Against Podnest's real API instead of the stand-in, with a database but without `engine`.
mod common;

use common::{Ran, podnest};
use podnest_actions::testing::Team;
use podnest_api::{EngineClient, app, guard};
use podnest_core::{Config, new_id};
use podnest_db::{
    entities::api_keys,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

struct Real {
    url: String,
    key: String,
    team_id: String,
    folder: tempfile::TempDir,
}

impl Real {
    async fn start(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let key = guard::new_token("pn_").unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(new_id("key")),
            team_id: Set(team.id.clone()),
            user_id: Set(team.owner.id.clone()),
            name: Set("laptop".to_owned()),
            token_hash: Set(guard::hash_token(&key)),
            permissions: Set(Json(json!(["*"]))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let folder = tempfile::tempdir().unwrap();
        let config = Config {
            data_dir: folder.path().to_owned(),
            engine_socket: folder.path().join("engine.sock"),
            ..Config::default()
        };
        let router = app(cx, EngineClient::new(&config.engine_socket), &config).0;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { url, key, team_id: team.id, folder }
    }

    async fn run(&self, args: &[&str], input: &str) -> Ran {
        podnest(self.folder.path(), args, &[], input).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_change_and_undo() {
    both(|db| async move {
        let real = Real::start(db).await;
        real.run(&["login", &real.url], "wrong\n").await.fails(1);
        real.run(&["login", &real.url], &format!("{}\n", real.key)).await.ok();

        let body = json!({ "team_id": real.team_id, "name": "Shop" }).to_string();
        let made = real.run(&["api", "POST", "/projects", &body], "").await.ok();
        let made: Value = serde_json::from_str(&made).unwrap();
        real.run(&["undo", made["audit_event_id"].as_str().unwrap()], "").await.ok();
        let list = real.run(&["api", "GET", "/projects"], "").await.ok();
        assert_eq!(serde_json::from_str::<Value>(&list).unwrap()["items"], json!([]));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_sees_that_engine_is_off() {
    both(|db| async move {
        let real = Real::start(db).await;
        real.run(&["login", &real.url], &real.key).await.ok();
        let ran = real.run(&["doctor"], "").await;
        assert_eq!(ran.code, 1);
        assert!(ran.out.contains("The API key is valid"), "{}", ran.out);
        assert!(ran.out.contains("problem"), "{}", ran.out);
    })
    .await;
}

#[ignore = "waits for the routes of services in PR 58, and passes with them"]
#[tokio::test(flavor = "multi_thread")]
async fn an_app_is_made_and_gets_its_settings() {
    both(|db| async move {
        let real = Real::start(db).await;
        real.run(&["login", &real.url], &real.key).await.ok();
        let body = json!({ "team_id": real.team_id, "name": "Shop" }).to_string();
        real.run(&["api", "POST", "/projects", &body], "").await.ok();

        std::fs::write(real.folder.path().join("index.html"), "hello").unwrap();
        // The upload is planned. Everything before it is real.
        let args = ["up", "--project", "shop", "--name", "Front page", "--yes"];
        let err = real.run(&args, "").await.fails(1);
        assert!(err.contains("not built yet"), "{err}");
        assert!(real.run(&["list"], "").await.ok().contains("front-page"));

        real.run(&["env", "set", "GREETING=hello", "--plain"], "").await.ok();
        real.run(&["env", "set", "GREETING=hello you", "--plain"], "").await.ok();
        real.run(&["env", "set", "TOKEN"], "s3cret").await.ok();
        let env = real.run(&["env"], "").await.ok();
        assert!(env.contains("hello you") && env.contains("(secret)"), "{env}");
        assert!(!env.contains("s3cret"), "{env}");

        #[cfg(unix)]
        {
            let ran = real.run(&["dev", "--", "sh", "-c", "echo $GREETING"], "").await;
            assert!(ran.err.contains("TOKEN"), "{}", ran.err);
            assert!(ran.ok().contains("hello you"));
        }
        real.run(&["env", "unset", "GREETING"], "").await.ok();
        assert!(!real.run(&["env"], "").await.ok().contains("GREETING"));
        assert!(real.run(&["deploys"], "").await.ok().contains("NUMBER"));
    })
    .await;
}
