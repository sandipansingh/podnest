//! Apps that sleep, through the API. The way with a real Caddy and a real app is in
//! `crates/engine/tests/app_sleep.rs`.

mod common;

use axum::{body::Body, http::Request};
use common::Web;
use podnest_actions::{areas::app_sleep, testing::Team};
use podnest_db::testing::both;
use serde_json::{Value, json};
use tower::ServiceExt;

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
async fn it_is_off_until_somebody_who_may_switches_it_on() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = new_app(&web, &owner, &team).await;
        let (get, put) = (format!("GET /services/{id}/sleep"), format!("PUT /services/{id}/sleep"));
        let after = |minutes: Option<u32>| json!({ "after_minutes": minutes });
        let read = async || web.call(&owner, &get, Value::Null).await.is(200);
        assert_eq!(read().await["after_minutes"], Value::Null);
        assert_eq!(read().await["asleep"], false);

        // A look first changes nothing.
        let plan = web.call(&owner, &format!("{put}?plan=true"), after(Some(30))).await.is(200);
        assert_eq!(plan["change"]["warnings"].as_array().unwrap().len(), 2);
        assert_eq!(read().await["after_minutes"], Value::Null);
        web.call(&owner, &put, after(Some(30))).await.is(200);
        assert_eq!(read().await["after_minutes"], 30);
        let error = web.call(&owner, &put, after(Some(1))).await.is(400);
        assert_eq!(error["error"]["field"], "after_minutes");

        let member = web.session(&team.member).await;
        web.call(&member, &get, Value::Null).await.is(200);
        web.call(&member, &put, after(None)).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &put, after(None)).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
        web.call(&owner, &put, after(None)).await.is(200);
        assert_eq!(read().await["after_minutes"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn only_caddy_can_wake_an_app() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = new_app(&web, &owner, &team).await;
        let put = format!("PUT /services/{id}/sleep");
        web.call(&owner, &put, json!({ "after_minutes": 30 })).await.is(200);
        let ask = async |host: &str, service: Option<&str>| {
            let mut request = Request::builder().uri("/api/v1/gate/asleep").header("host", host);
            for (name, value) in [("x-forwarded-method", "GET"), ("accept", "text/html")] {
                request = request.header(name, value);
            }
            if let Some(service) = service {
                request = request.header("x-podnest-service", service);
            }
            let request = request.body(Body::empty()).unwrap();
            web.router.clone().oneshot(request).await.unwrap().status().as_u16()
        };
        const APP: &str = "shop.apps.example.com";
        assert_eq!(ask(APP, Some(&id)).await, 204, "it is awake");

        let tx = web.cx.db.begin_write().await.unwrap();
        app_sleep::set_asleep(&tx, &id, true).await.unwrap();
        tx.commit().await.unwrap();
        let waking = async || app_sleep::is_waking(web.cx.db.read(), &id).await.unwrap();
        assert_ne!(ask(APP, None).await, 204);
        assert_ne!(ask(APP, Some("svc_other")).await, 204);
        assert!(!waking().await);
        // Nobody works on the job here, so the person sees the page about it.
        assert_eq!(ask(APP, Some(&id)).await, 503);
        assert!(waking().await);
    })
    .await;
}
