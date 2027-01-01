//! The setting that opens the most visited pages before a new version goes live, through the API.
//! The way with a real app is in `crates/engine/tests/visited_pages.rs`.

mod common;

use common::Web;
use podnest_actions::{
    areas::request_logs::{DAY_MS, PAGE},
    testing::Team,
};
use podnest_db::{
    entities::visitor_counts,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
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
async fn it_says_which_pages_it_opens_and_who_may_change_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = new_service(&web, &owner, &team).await;
        let get = format!("GET /services/{id}/visited-pages");
        let put = format!("PUT /services/{id}/visited-pages");
        let read = async || web.call(&owner, &get, Value::Null).await.is(200);
        let start = read().await;
        assert_eq!((&start["on"], &start["skip"]), (&json!(false), &json!([])));
        assert_eq!((&start["request_logs"], &start["pages"]), (&json!(false), &json!([])));

        let rows = ["/prices", "/cart"].map(|path| visitor_counts::ActiveModel {
            service_id: Set(id.clone()),
            day: Set(web.cx.clock.now_ms().div_euclid(DAY_MS)),
            kind: Set(PAGE.to_owned()),
            name: Set(path.to_owned()),
            count: Set(9),
        });
        let rows = visitor_counts::Entity::insert_many(rows);
        rows.exec_without_returning(web.cx.db.usage()).await.unwrap();

        // A look first changes nothing.
        let on = json!({ "on": true, "skip": ["/cart"] });
        let plan = web.call(&owner, &format!("{put}?plan=true"), on.clone()).await.is(200);
        assert_eq!(plan["change"]["warnings"].as_array().unwrap().len(), 2);
        assert_eq!(read().await["on"], false);
        web.call(&owner, &put, on.clone()).await.is(200);
        let now = read().await;
        assert_eq!(now["on"], true);
        assert_eq!(now["pages"], json!([{ "path": "/prices", "views": 9 }]));
        let wrong = json!({ "on": true, "skip": ["cart"] });
        web.call(&owner, &put, wrong).await.fails(400, "invalid");

        let member = web.session(&team.member).await;
        web.call(&member, &get, Value::Null).await.is(200);
        web.call(&member, &put, on.clone()).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &put, on.clone()).await.fails(404, "not_found");
        web.call(&stranger, &put, json!({ "on": true })).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");

        // What was named stays when it is left out.
        web.call(&owner, &put, json!({ "on": false })).await.is(200);
        let now = read().await;
        assert_eq!((&now["on"], &now["skip"]), (&json!(false), &json!(["/cart"])));
    })
    .await;
}
