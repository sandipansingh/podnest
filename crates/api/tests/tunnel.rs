mod common;

use common::Web;
use podnest_actions::{LOCAL_SERVER, areas::tunnel, testing::Team};
use podnest_db::{
    entities::settings,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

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
