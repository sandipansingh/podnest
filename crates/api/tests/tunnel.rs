mod common;

use axum::{Json as AxumJson, Router, response::IntoResponse, routing::get};
use common::Web;
use podnest_actions::{LOCAL_SERVER, areas::tunnel, testing::Team};
use podnest_db::{
    entities::settings,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};
use tokio::net::UnixListener;

fn line(method: &str) -> String {
    format!("{method} /servers/{LOCAL_SERVER}/tunnel")
}

#[tokio::test]
async fn the_tunnel_is_switched_on_and_off() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let off = json!({
            "on": false, "through": null, "state": "off", "problems": [], "open_when_away": false
        });
        assert_eq!(web.call(&owner, &line("GET"), Value::Null).await.is(200), off);

        let login = json!({ "api_token": "cf-secret" });
        let done = web.call(&owner, &line("PUT"), login).await;
        assert!(!done.text.contains("cf-secret"));
        let done = done.is(200);
        let reply = web.call(&owner, &line("GET"), Value::Null).await;
        assert!(!reply.text.contains("cf-secret"));
        // `engine` has not looked yet.
        let on = json!({
            "on": true, "through": "account", "state": "connecting", "problems": [],
            "open_when_away": false
        });
        assert_eq!(reply.is(200), on);

        web.call(&owner, &line("PATCH"), json!({ "open_when_away": true })).await.is(200);
        let reply = web.call(&owner, &line("GET"), Value::Null).await.is(200);
        assert_eq!(reply["open_when_away"], true);
        web.call(&owner, &line("PATCH"), json!({ "open_when_away": false })).await.is(200);

        web.call(&owner, &line("DELETE"), Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &line("GET"), Value::Null).await.is(200), off);
        assert!(done["audit_event_id"].is_string());
    })
    .await;
}

#[tokio::test]
async fn it_shows_what_the_engine_found() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        web.call(&owner, &line("PUT"), json!({ "api_token": "abc" })).await.is(200);
        let problems = json!([{ "host": "a.example.com", "message": "No." }]);
        let tx = db.begin_write().await.unwrap();
        settings::Entity::insert(settings::ActiveModel {
            id: Set("set_status".to_owned()),
            key: Set(tunnel::STATUS.to_owned()),
            value: Set(Some(Json(json!({ "state": "connected", "problems": problems })))),
            value_sealed: Set(None),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let seen = web.call(&owner, &line("GET"), Value::Null).await.is(200);
        assert_eq!((&seen["state"], &seen["problems"]), (&json!("connected"), &problems));
    })
    .await;
}

#[tokio::test]
async fn it_shows_where_the_addresses_lead_before_the_switch() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let line = format!("{}/addresses", line("GET"));
        web.call(&owner, &line, Value::Null).await.fails(409, "conflict");

        let found = json!([
            { "host": "shop.example.com", "leads_to": ["203.0.113.7"], "known": true }
        ]);
        let answer = found.clone();
        let engine = Router::new().route(
            "/tunnel/addresses",
            get(async move || AxumJson(answer.clone()).into_response()),
        );
        let listener = UnixListener::bind(web.folder.path().join("engine.sock")).unwrap();
        tokio::spawn(async move { axum::serve(listener, engine).await });
        assert_eq!(web.call(&owner, &line, Value::Null).await.is(200), found);

        let member = web.session(&team.member).await;
        web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn it_takes_exactly_one_token() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for body in [json!({}), json!({ "api_token": "a", "tunnel_token": "b" })] {
            web.call(&owner, &line("PUT"), body).await.fails(400, "invalid");
        }
        let answer = web.call(&owner, &line("PUT"), json!({ "tunnel_token": "nonsense-x" })).await;
        assert!(!answer.fails(400, "invalid").contains("nonsense-x"));
    })
    .await;
}

#[tokio::test]
async fn only_the_first_teams_owner_may_use_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        let member = web.session(&team.member).await;
        for (method, body) in [
            ("GET", Value::Null),
            ("PUT", json!({ "api_token": "a" })),
            ("PATCH", json!({ "open_when_away": true })),
            ("DELETE", Value::Null),
        ] {
            web.call(&stranger, &line(method), body.clone()).await.fails(404, "not_found");
            if method != "GET" {
                web.call(&member, &line(method), body).await.fails(403, "forbidden");
            }
        }
        let owner = web.session(&team.owner).await;
        web.call(&owner, "GET /servers/srv_none/tunnel", Value::Null).await.fails(404, "not_found");
    })
    .await;
}
