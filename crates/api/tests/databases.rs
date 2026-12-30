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
