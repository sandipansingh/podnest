//! Who may open the dashboard. The web server keeps the others out, see
//! `crates/engine/tests/site_rules.rs`.

mod common;

use axum::{body::Body, http::Request};
use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};
use tower::ServiceExt;

const PATH: &str = "/api/v1/system/dashboard-addresses";

async fn put(web: &Web, cookie: &str, from: &str, allow: Value) -> u16 {
    let request = Request::put(PATH)
        .header("cookie", cookie)
        .header("host", "deploy.test")
        .header("origin", "https://deploy.test")
        .header("content-type", "application/json")
        .header("x-forwarded-for", from)
        .body(Body::from(json!({ "allow": allow }).to_string()))
        .unwrap();
    web.router.clone().oneshot(request).await.unwrap().status().as_u16()
}

#[tokio::test]
async fn an_owner_keeps_others_out_but_never_themselves() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, admin) = (web.session(&team.owner).await, web.session(&team.admin).await);
        let get = "GET /system/dashboard-addresses";
        let now = web.call(&owner, get, Value::Null).await.is(200);
        assert_eq!(now, json!({ "allow": [], "yours": null }));
        web.call(&admin, get, Value::Null).await.is(403);

        let office = json!(["203.0.113.0/24"]);
        assert_eq!(put(&web, &admin, "203.0.113.9", office.clone()).await, 403);
        assert_eq!(put(&web, &owner, "198.51.100.1", office.clone()).await, 400);
        // Nobody knows where they are.
        let set = "PUT /system/dashboard-addresses";
        web.call(&owner, set, json!({ "allow": office })).await.is(409);
        assert_eq!(put(&web, &owner, "203.0.113.9", office.clone()).await, 200);
        assert_eq!(web.call(&owner, get, Value::Null).await.is(200)["allow"], office);
        web.call(&owner, set, json!({ "allow": [] })).await.is(200);
        assert_eq!(web.call(&owner, get, Value::Null).await.is(200)["allow"], json!([]));
    })
    .await;
}
