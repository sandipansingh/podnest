//! The setting that lets Podnest restart an app, through the API. The way with a real app is in
//! `crates/engine/tests/self_heal.rs`.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

async fn new_service(web: &Web, owner: &str, team: &Team) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"], "kind": "app", "name": "Web",
    });
    let made = web.call(owner, "POST /services", new).await.is(200);
    made["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn it_is_off_until_somebody_who_may_switches_it_on() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = new_service(&web, &owner, &team).await;
        let get = format!("GET /services/{id}/self-heal");
        let put = format!("PUT /services/{id}/self-heal");
        let read = async || web.call(&owner, &get, Value::Null).await.is(200);
        let start = read().await;
        assert_eq!((&start["on"], &start["gave_up"]), (&json!(false), &json!(false)));
        assert_eq!(start["restarts"], json!([]));

        // A look first changes nothing.
        let on = json!({ "on": true });
        let plan = web.call(&owner, &format!("{put}?plan=true"), on.clone()).await.is(200);
        assert_eq!(plan["change"]["warnings"].as_array().unwrap().len(), 2);
        assert_eq!(read().await["on"], false);
        web.call(&owner, &put, on.clone()).await.is(200);
        assert_eq!(read().await["on"], true);

        let member = web.session(&team.member).await;
        web.call(&member, &get, Value::Null).await.is(200);
        web.call(&member, &put, on.clone()).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &put, on.clone()).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
        web.call(&owner, &put, json!({ "on": false })).await.is(200);
        assert_eq!(read().await["on"], false);
    })
    .await;
}
