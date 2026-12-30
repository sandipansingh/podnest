mod common;

use common::Web;
use podnest_actions::{
    Outcome,
    areas::databases::{CreateDatabase, NewDatabase},
    run,
    testing::Team,
};
use podnest_db::{Db, entities::*, sea_orm::EntityTrait, testing::both};
use serde_json::{Value, json};

/// A database made as `POST /services` does it.
async fn with_database(db: Db) -> (Web, Team, String) {
    let (web, team) = Web::with_team(db).await;
    let owner = web.session(&team.owner).await;
    web.new_project(&owner, &team, "Shop").await;
    let environment = environments::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap();
    let action = CreateDatabase::new(NewDatabase {
        environment_id: environment.id,
        server_id: podnest_actions::LOCAL_SERVER.into(),
        name: "Shop DB".into(),
        engine: "postgres".into(),
        version: Some("17".into()),
        ..Default::default()
    })
    .unwrap();
    let Outcome::Done { value, .. } = run(&web.cx, &team.owner, action).await.unwrap() else {
        panic!("it waits for approval")
    };
    (web, team, value.id)
}

#[tokio::test]
async fn the_connection_shows_everything_but_the_password() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let member = web.session(&team.member).await;
        let line = format!("GET /databases/{id}/connection");
        assert_eq!(
            web.call(&member, &line, Value::Null).await.is(200),
            json!({
                "engine": "postgres",
                "version": "17",
                "username": "app",
                "database_name": "app",
                "host": "shop-db",
                "port": 5432,
                "public_host": null,
                "public_port": null,
                "url_without_password": "postgres://app:PASSWORD@shop-db:5432/app",
            })
        );

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        let real = web.call(&stranger, &line, Value::Null).await;
        let fake = web.call(&stranger, "GET /databases/svc_none/connection", Value::Null).await;
        assert_eq!((real.status, &real.text), (404, &fake.text));
        web.call("", &line, Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn only_a_random_password_is_shown_and_only_once() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let admin = web.session(&team.admin).await;
        let line = format!("POST /databases/{id}/password");

        let done = web.call(&admin, &line, json!({})).await.is(200);
        assert_eq!(done["id"], json!(id));
        assert_eq!(done["password"].as_str().unwrap().len(), 48);

        // Taking it back must not show the older one.
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        let undone = web.call(&admin, &undo, Value::Null).await;
        assert_eq!(undone.status, 200);
        assert!(!undone.text.contains("password"), "{}", undone.text);

        let own = json!({ "password": "correct horse" });
        let done = web.call(&admin, &line, own.clone()).await;
        assert!(!done.text.contains("correct horse"));
        assert_eq!(done.is(200)["password"], Value::Null);

        let plan = web.call(&admin, &format!("{line}?plan=true"), json!({})).await.is(200);
        assert!(plan["change"]["warnings"][0].as_str().unwrap().contains("restarts"));
        let short = json!({ "password": "short" });
        assert_eq!(web.call(&admin, &line, short).await.is(400)["error"]["field"], "password");
        let member = web.session(&team.member).await;
        web.call(&member, &line, own).await.fails(403, "forbidden");
    })
    .await;
}

/// A project's first environment, and a new service in it.
async fn new_service(web: &Web, owner: &str, team: &Team, mut new: Value) -> common::Reply {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    new["environment_id"] = environments["items"][0]["id"].clone();
    web.call(owner, "POST /services", new).await
}

#[tokio::test]
async fn a_database_is_a_service() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let new = json!({
            "kind": "database",
            "name": "Shop DB",
            "database": { "engine": "postgres", "version": "17", "database_name": "shop" },
            "settings": { "memory_mb": 512 },
        });
        let made = new_service(&web, &owner, &team, new).await.is(200);
        assert_eq!(made["password"].as_str().unwrap().len(), 48);
        let id = made["id"].as_str().unwrap();
        let line = |method: &str, end: &str| format!("{method} /services/{id}{end}");
        let read = async || web.call(&owner, &line("GET", ""), Value::Null).await;
        let service = read().await.is(200);
        assert_eq!(service["kind"], "database");
        assert_eq!(service["settings"]["memory_mb"], 512);
        assert_eq!(service["url"], Value::Null);
        let connection = format!("GET /databases/{id}/connection");
        let connection = web.call(&owner, &connection, Value::Null).await.is(200);
        assert_eq!(connection["url_without_password"], "postgres://app:PASSWORD@shop-db:5432/shop");

        // Only what is given changes, and null goes back to the default.
        let edit = json!({ "settings": { "cpu_milli": 500 } });
        web.call(&owner, &line("PATCH", ""), edit).await.is(200);
        let edit = json!({ "name": "Orders", "settings": { "memory_mb": null } });
        web.call(&owner, &line("PATCH", ""), edit).await.is(200);
        let service = read().await.is(200);
        assert_eq!((&service["name"], &service["slug"]), (&json!("Orders"), &json!("shop-db")));
        assert_eq!(service["settings"]["memory_mb"], 1024);
        assert_eq!(service["settings"]["cpu_milli"], 500);

        web.call(&owner, &line("POST", "/restart"), Value::Null).await.is(200);
        web.call(&owner, &line("POST", "/stop"), Value::Null).await.is(200);
        assert_eq!(read().await.is(200)["settings"]["stopped"], true);
        web.call(&owner, &line("POST", "/restart"), Value::Null).await.fails(409, "conflict");
        web.call(&owner, &line("POST", "/start"), Value::Null).await.is(200);

        let done = web.call(&owner, &line("DELETE", ""), Value::Null).await.is(200);
        read().await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        read().await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_database_that_makes_no_sense_is_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let postgres = json!({ "engine": "postgres" });
        for (field, new) in [
            ("database", json!({ "kind": "database", "name": "a" })),
            ("database", json!({ "kind": "app", "name": "a", "database": postgres })),
            ("engine", json!({ "kind": "database", "name": "a", "database": { "engine": "x" } })),
            (
                "port",
                json!({ "kind": "database", "name": "a", "database": postgres,
                    "settings": { "port": 3000 } }),
            ),
            (
                "memory_mb",
                json!({ "kind": "database", "name": "a", "database": postgres,
                    "settings": { "memory_mb": "much" } }),
            ),
            (
                "source",
                json!({ "kind": "database", "name": "a", "database": postgres,
                    "source": { "kind": "github", "repo": "someone/shop" } }),
            ),
        ] {
            let answer = new_service(&web, &owner, &team, new.clone()).await.is(400);
            assert_eq!(answer["error"]["field"], field, "{new}");
        }
        // A password of one's own is not sent back.
        let own = json!({ "engine": "postgres", "password": "correct horse" });
        let new = json!({ "kind": "database", "name": "a", "database": own });
        let made = new_service(&web, &owner, &team, new).await;
        assert!(!made.text.contains("password"), "{}", made.text);
        made.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_stranger_cannot_tell_that_a_database_exists() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let member = web.session(&team.member).await;
        for (method, end) in [
            ("PATCH", ""),
            ("DELETE", ""),
            ("POST", "/stop"),
            ("POST", "/start"),
            ("POST", "/restart"),
        ] {
            let line = |id: &str| format!("{method} /services/{id}{end}");
            let body = json!({ "name": "Mine" });
            let real = web.call(&stranger, &line(&id), body.clone()).await;
            let fake = web.call(&stranger, &line("svc_none"), body.clone()).await;
            assert_eq!((real.status, &real.text), (404, &fake.text), "{method} {end}");
            if end != "/restart" {
                web.call(&member, &line(&id), body).await.fails(403, "forbidden");
            }
        }
    })
    .await;
}
