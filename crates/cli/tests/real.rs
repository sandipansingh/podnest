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
