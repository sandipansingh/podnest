//! Docker Swarm through the API. What runs there is tested in `crates/engine/tests/swarm.rs`.

mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn it_is_off_and_cannot_be_switched_on_yet() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"], "name": "Shop",
            "compose": "services: { web: { image: busybox } }",
        });
        let made = web.call(&owner, "POST /compose", new).await.is(200);
        let path = format!("/services/{}/swarm", made["id"].as_str().unwrap());

        let now = web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        assert_eq!(now, json!({ "available": false, "on": false, "servers": [] }));
        let set =
            async |on: bool| web.call(&owner, &format!("PUT {path}"), json!({ "on": on })).await;
        set(true).await.is(501);
        set(false).await.is(200);
        web.call(&owner, "GET /services/svc_no/swarm", Value::Null).await.is(404);
    })
    .await;
}
