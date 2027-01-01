//! The note and the icon of an app, through the API.

mod common;

use base64::{Engine, prelude::BASE64_STANDARD};
use common::{Web, request};
use http_body_util::BodyExt;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};
use tower::ServiceExt;

/// One pixel.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

async fn new_app(web: &Web, owner: &str, team: &Team) -> String {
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
async fn everybody_who_sees_the_app_reads_the_note_and_only_some_change_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = new_app(&web, &owner, &team).await;
        let (get, put) = (format!("GET /services/{id}/note"), format!("PUT /services/{id}/note"));
        let html = json!({ "text": "Ask <img src=x onerror=alert(1)> first" });
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), json!({ "text": null }));

        web.call(&owner, &format!("{put}?plan=true"), html.clone()).await.is(200);
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), json!({ "text": null }));
        web.call(&owner, &put, html.clone()).await.is(200);
        let error = web.call(&owner, &put, json!({ "text": "a".repeat(2001) })).await.is(400);
        assert_eq!(error["error"]["field"], "text");

        let member = web.session(&team.member).await;
        assert_eq!(web.call(&member, &get, Value::Null).await.is(200), html);
        web.call(&member, &put, json!({ "text": null })).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &put, html).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn an_icon_is_only_ever_a_picture_and_only_for_those_who_see_the_app() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = new_app(&web, &owner, &team).await;
        let put = format!("PUT /services/{id}/icon");
        let get = format!("GET /services/{id}/icon");
        let picture =
            |kind: &str, data: &str| json!({ "picture": format!("data:{kind};base64,{data}") });
        web.call(&owner, &get, Value::Null).await.fails(404, "not_found");
        let svg = BASE64_STANDARD.encode("<svg><script>alert(1)</script></svg>");
        for wrong in
            [picture("image/svg+xml", &svg), picture("image/png", &svg), picture("text/html", PNG)]
        {
            let error = web.call(&owner, &put, wrong).await.is(400);
            assert_eq!(error["error"]["field"], "picture");
        }
        web.call(&owner, &put, picture("image/png", PNG)).await.is(200);

        let member = web.session(&team.member).await;
        web.call(&member, &put, json!({ "picture": null })).await.fails(403, "forbidden");
        let list = web.call(&member, "GET /icons", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["service_id"], *id);
        let address = list["items"][0]["address"].as_str().unwrap();
        assert!(address.starts_with(&format!("/api/v1/services/{id}/icon?v=")), "{address}");
        let answer = web.router.clone().oneshot(request(&member, &get, Value::Null)).await.unwrap();
        assert_eq!(answer.status(), 200);
        let headers = answer.headers().clone();
        assert_eq!(headers["content-type"], "image/png");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["content-security-policy"], "default-src 'none'; sandbox");
        assert_eq!(headers["cross-origin-resource-policy"], "same-origin");
        assert!(headers["cache-control"].to_str().unwrap().starts_with("private"));
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(BASE64_STANDARD.encode(&bytes), PNG);

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        assert_eq!(
            web.call(&stranger, "GET /icons", Value::Null).await.is(200)["items"],
            json!([])
        );
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
        web.call("", "GET /icons", Value::Null).await.fails(401, "signed_out");

        // Also what is in the bin has no icon to show.
        web.call(&owner, &format!("DELETE /services/{id}"), Value::Null).await.is(200);
        assert_eq!(web.call(&owner, "GET /icons", Value::Null).await.is(200)["items"], json!([]));
        web.call(&owner, &get, Value::Null).await.fails(404, "not_found");
    })
    .await;
}
