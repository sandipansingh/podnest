//! Stopping, starting and restarting an app through the API. The test with a real container is in
//! `crates/engine/tests/deploy.rs`.

mod common;

use common::Web;
use podnest_db::{
    entities::{jobs, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};

#[tokio::test]
async fn an_app_stops_starts_and_restarts() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Shop",
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let service = web.call(&owner, "POST /services", new).await.is(200);
        let id = service["id"].as_str().unwrap();
        let line = |what: &str| format!("POST /services/{id}/{what}");
        let post = async |who: &str, what: &str| web.call(who, &line(what), Value::Null).await;

        // Nothing is live yet.
        for what in ["stop", "start", "restart"] {
            post(&owner, what).await.fails(409, "conflict");
        }
        let made = web.call(&owner, &line("deploys"), json!({})).await.is(200);
        let tx = web.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::LiveDeployId, Expr::value(made["id"].as_str().unwrap()))
            .filter(services::Column::Id.eq(id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        post(&owner, "start").await.fails(409, "conflict");
        post(&owner, "restart").await.is(200);
        post(&owner, "stop").await.is(200);
        let app = format!("GET /services/{id}");
        assert_eq!(web.call(&owner, &app, Value::Null).await.is(200)["stopped"], true);
        let all = web.call(&owner, "GET /services", Value::Null).await.is(200);
        assert_eq!(all["items"][0]["stopped"], true);
        post(&owner, "stop").await.fails(409, "conflict");
        post(&owner, "restart").await.fails(409, "conflict");

        // A member may restart, but neither stop nor start.
        post(&member, "start").await.fails(403, "forbidden");
        let started = post(&owner, "start").await.is(200);
        post(&member, "stop").await.fails(403, "forbidden");
        post(&member, "restart").await.is(200);
        assert_eq!(web.call(&member, &app, Value::Null).await.is(200)["stopped"], false);

        // Undoing the start stops it again.
        let undo =
            format!("POST /audit-events/{}/undo", started["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &app, Value::Null).await.is(200)["stopped"], true);
        // Whoever deploys now hears that nobody sees it yet.
        let plan = format!("{}?plan=true", line("deploys"));
        let plan = web.call(&owner, &plan, json!({})).await.is(200);
        assert!(plan["change"]["warnings"][0].as_str().unwrap().contains("is stopped"), "{plan}");

        let jobs = jobs::Entity::find().all(web.cx.db.read()).await.unwrap();
        let jobs: Vec<_> = jobs.iter().filter(|job| job.payload.0["handler"] == "power").collect();
        let restarts = jobs.iter().filter(|job| job.payload.0["restart"] == true).count();
        assert_eq!((jobs.len(), restarts), (5, 2));
    })
    .await;
}
