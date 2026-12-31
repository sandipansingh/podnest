mod common;

use common::Web;
use podnest_actions::areas::ci_runners::{self, State};
use podnest_core::new_id;
use podnest_db::{
    entities::connections,
    kinds::ConnectionKind,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

#[tokio::test]
async fn a_runner_is_set_up_listed_and_deleted() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        // Its settings need a real key, which does not matter here.
        let connection = new_id("con");
        let tx = web.cx.db.begin_write().await.unwrap();
        let row = connections::ActiveModel {
            id: Set(connection.clone()),
            team_id: Set(team.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set("github".into()),
            name: Set("GitHub".into()),
            settings_sealed: Set("x".to_owned().into()),
            status: Set("unchecked".into()),
        };
        connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let setup = json!({ "connection_id": connection, "repo": "acme/shop" });
        let id = web.call(&owner, "POST /ci-runners", setup.clone()).await.is(200);
        let id = id["id"].as_str().unwrap().to_owned();

        let list = async || web.call(&owner, "GET /ci-runners", Value::Null).await.is(200);
        let mut shown = json!({
            "id": id, "connection_id": connection, "repo": "acme/shop", "label": "podnest",
            "server_id": "srv_local", "at_once": 1, "memory_mb": 2048, "cpu_milli": 2000,
            "running": 0, "problem": null,
        });
        assert_eq!(list().await, json!([shown]));
        let state = State { running: 2, problem: Some("No.".into()), ..State::default() };
        let tx = web.cx.db.begin_write().await.unwrap();
        ci_runners::save_state(&tx, &id, Some(&state)).await.unwrap();
        tx.commit().await.unwrap();

        let mut more = setup;
        more["at_once"] = json!(2);
        web.call(&owner, &format!("PUT /ci-runners/{id}"), more.clone()).await.is(200);
        for (name, value) in
            [("at_once", json!(2)), ("running", json!(2)), ("problem", json!("No."))]
        {
            shown[name] = value;
        }
        assert_eq!(list().await, json!([shown]));

        for person in [&team.admin, &team.member] {
            let other = web.session(person).await;
            web.call(&other, "GET /ci-runners", Value::Null).await.fails(403, "forbidden");
            web.call(&other, "POST /ci-runners", more.clone()).await.fails(403, "forbidden");
            let line = format!("DELETE /ci-runners/{id}");
            web.call(&other, &line, Value::Null).await.fails(403, "forbidden");
        }
        web.call(&owner, &format!("DELETE /ci-runners/{id}"), Value::Null).await.is(200);
        assert_eq!(list().await, json!([]));
    })
    .await;
}
