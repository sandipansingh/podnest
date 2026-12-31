mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{
    Db,
    entities::{command_runs, deploys, services},
    kinds::{CommandState, DeployState, DeployTrigger},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

fn id(answer: &Value) -> String {
    answer["id"].as_str().unwrap().to_owned()
}

/// An app with a live version.
async fn new_app(web: &Web, db: &Db, cookie: &str, team: &Team) -> String {
    let project = web.new_project(cookie, team, "Shop").await;
    let list = format!("GET /environments?project_id={project}");
    let environments = web.call(cookie, &list, Value::Null).await.is(200);
    let environment = &environments["items"][0]["id"];
    let new = json!({ "environment_id": environment, "kind": "app", "name": "shop" });
    let app = id(&web.call(cookie, "POST /services", new).await.is(200));
    let tx = db.begin_write().await.unwrap();
    deploys::Entity::insert(deploys::ActiveModel {
        id: Set("dep_1".into()),
        service_id: Set(app.clone()),
        number: Set(1),
        state: Set(DeployState::Ready),
        url_id: Set("one".into()),
        trigger: Set(DeployTrigger::Manual),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    let live = services::ActiveModel {
        id: Set(app.clone()),
        live_deploy_id: Set(Some("dep_1".into())),
        ..Default::default()
    };
    live.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    app
}

#[tokio::test]
async fn a_command_from_start_to_end() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let app = new_app(&web, &db, &owner, &team).await;
        let all = format!("/services/{app}/commands");
        let new = json!({ "command": "npm run migrate" });
        let one = id(&web.call(&owner, &format!("POST {all}"), new.clone()).await.is(200));
        let one = format!("{all}/{one}");

        // What it wrote can hold anything that the app sees, so the logs right is not enough.
        for (line, body) in [
            (format!("GET {all}"), Value::Null),
            (format!("GET {one}"), Value::Null),
            (format!("POST {all}"), new),
            (format!("POST {one}/stop"), Value::Null),
        ] {
            web.call(&member, &line, body.clone()).await.fails(403, "forbidden");
            web.call(&stranger, &line, body).await.fails(404, "not_found");
        }

        let row = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&row["state"], &row["limit_minutes"]), (&json!("waiting"), &json!(60)));
        let tx = db.begin_write().await.unwrap();
        let run = command_runs::ActiveModel {
            id: Set(id(&row)),
            state: Set(CommandState::Running),
            output: Set(Some("moved 3 tables".into())),
            ..Default::default()
        };
        run.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let row = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(row["output"], "moved 3 tables");
        // The list is read again and again, so it stays small.
        let list = web.call(&owner, &format!("GET {all}"), Value::Null).await.is(200);
        assert_eq!(
            (&list["items"][0]["id"], &list["items"][0]["output"]),
            (&row["id"], &Value::Null)
        );

        web.call(&owner, &format!("POST {one}/stop"), Value::Null).await.is(200);
        let row = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(row["state"], "stopping");
        web.call(&owner, &format!("POST {one}/stop"), Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_run_is_only_found_at_its_own_app() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let app = new_app(&web, &db, &owner, &team).await;
        let new = json!({ "command": "true" });
        let run =
            id(&web.call(&owner, &format!("POST /services/{app}/commands"), new).await.is(200));
        let list = web.call(&owner, "GET /environments", Value::Null).await.is(200);
        let environment = &list["items"][0]["id"];
        let new = json!({ "environment_id": environment, "kind": "app", "name": "blog" });
        let blog = id(&web.call(&owner, "POST /services", new).await.is(200));
        let wrong = format!("/services/{blog}/commands/{run}");
        web.call(&owner, &format!("GET {wrong}"), Value::Null).await.fails(404, "not_found");
        web.call(&owner, &format!("POST {wrong}/stop"), Value::Null).await.fails(404, "not_found");
    })
    .await;
}
