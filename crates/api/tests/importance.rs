//! Which apps sleep when memory is low, through the API. The way with real apps is in
//! `crates/engine/tests/importance.rs`.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn an_app_stays_on_until_somebody_who_may_chooses_otherwise() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"], "kind": "app", "name": "Web",
        });
        let made = web.call(&owner, "POST /services", new).await.is(200);
        let id = made["id"].as_str().unwrap();
        let get = format!("GET /services/{id}/importance");
        let put = format!("PUT /services/{id}/importance");
        let place = |place: Option<&str>| json!({ "place": place });
        let read = async || web.call(&owner, &get, Value::Null).await.is(200)["place"].clone();
        assert_eq!(read().await, Value::Null);

        // A look first changes nothing.
        let first = place(Some("first"));
        let plan = web.call(&owner, &format!("{put}?plan=true"), first.clone()).await.is(200);
        assert_eq!(plan["change"]["warnings"].as_array().unwrap().len(), 2);
        assert_eq!(read().await, Value::Null);
        web.call(&owner, &put, first).await.is(200);
        assert_eq!(read().await, "first");

        let member = web.session(&team.member).await;
        web.call(&member, &get, Value::Null).await.is(200);
        web.call(&member, &put, place(None)).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &put, place(None)).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
        web.call(&owner, &put, place(None)).await.is(200);
        assert_eq!(read().await, Value::Null);
    })
    .await;
}
