mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{entities::environments, sea_orm::EntityTrait, testing::both};
use serde_json::{Value, json};

#[tokio::test]
async fn the_targets_of_a_log_are_set_shown_and_taken_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        web.new_project(&owner, &team, "Shop").await;
        let environment = environments::Entity::find().one(web.cx.db.read()).await.unwrap();
        let new = json!({
            "environment_id": environment.unwrap().id, "kind": "app", "name": "Shop",
        });
        let shop = web.call(&owner, "POST /services", new).await.is(200)["id"].clone();
        let new = json!({
            "team_id": team.id, "kind": "logs", "provider": "loki", "name": "Our logs",
            "settings": { "url": "https://loki.example.com", "password": "hunter2" },
        });
        let logs = web.call(&owner, "POST /connections", new).await.is(200)["id"].clone();

        let path = format!("/services/{}/log-targets", shop.as_str().unwrap());
        let (get, put) = (format!("GET {path}"), format!("PUT {path}"));
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200)["items"], json!([]));

        let body = json!({ "connection_ids": [logs] });
        let done = web.call(&owner, &put, body.clone()).await.is(200);
        assert_eq!(done["connection_ids"], json!([logs]));
        let shown = web.call(&owner, &get, Value::Null).await;
        assert!(!shown.text.contains("hunter2"), "{}", shown.text);
        let expected = json!([{
            "connection_id": logs, "name": "Our logs", "provider": "loki", "status": "unchecked",
        }]);
        assert_eq!(shown.is(200)["items"], expected);

        let member = web.session(&team.member).await;
        assert_eq!(web.call(&member, &get, Value::Null).await.is(200)["items"], expected);
        web.call(&member, &put, body.clone()).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &put, body).await.fails(404, "not_found");

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200)["items"], json!([]));
    })
    .await;
}
