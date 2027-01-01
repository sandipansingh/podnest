//! The search for secrets in public pages, through the API. The way with a real app is in
//! `crates/engine/tests/public_secrets.rs`.

mod common;

use common::Web;
use podnest_actions::{
    areas::public_secrets::{Leak, Seen, TRIES, save_seen},
    testing::Team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{deploys, members, roles, services},
    kinds::{DeployState, DeployTrigger},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
    values::Json,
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

/// A role that may see apps, but no env vars.
async fn sees_no_env(web: &Web, team: &Team) {
    let tx = web.cx.db.begin_write().await.unwrap();
    let role = new_id("role");
    roles::Entity::insert(roles::ActiveModel {
        id: Set(role.clone()),
        team_id: Set(Some(team.id.clone())),
        name: Set(role.clone()),
        permissions: Set(Json(json!(["services.read"]))),
        built_in: Set(false),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    members::Entity::update_many()
        .set(members::ActiveModel { role_id: Set(role), ..Default::default() })
        .filter(members::Column::UserId.eq(&team.member.id))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn goes_live(web: &Web, service_id: &str) {
    let tx = web.cx.db.begin_write().await.unwrap();
    deploys::Entity::insert(deploys::ActiveModel {
        id: Set("dep_1".to_owned()),
        service_id: Set(service_id.to_owned()),
        number: Set(1),
        url_id: Set("abcdefghij".to_owned()),
        state: Set(DeployState::Ready),
        trigger: Set(DeployTrigger::Manual),
        settings: Set(Json(json!({}))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    let live = services::ActiveModel {
        id: Set(service_id.to_owned()),
        live_deploy_id: Set(Some("dep_1".to_owned())),
        ..Default::default()
    };
    services::Entity::update(live).exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

async fn finds(web: &Web, service_id: &str, seen: Seen) {
    let tx = web.cx.db.begin_write().await.unwrap();
    let seen = Seen { deploy_id: "dep_1".to_owned(), at_ms: 5, ..seen };
    assert!(save_seen(&tx, service_id, &seen).await.unwrap());
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn who_may_not_see_env_vars_only_learns_that_something_was_found() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = new_service(&web, &owner, &team).await;
        goes_live(&web, &id).await;
        let get = format!("GET /services/{id}/public-secrets");
        let put = format!("PUT /services/{id}/public-secrets");
        let read = async |who: &str| web.call(who, &get, Value::Null).await.is(200);
        assert_eq!(read(&owner).await, json!({ "on": false, "cannot": null, "search": null }));

        let on = json!({ "on": true });
        web.call(&owner, &format!("{put}?plan=true"), on.clone()).await.is(200);
        assert_eq!(read(&owner).await["on"], false);
        web.call(&owner, &put, on.clone()).await.is(200);
        assert_eq!(read(&owner).await["search"], Value::Null);

        finds(&web, &id, Seen { tries: 1, ..Seen::default() }).await;
        assert_eq!(read(&owner).await["search"], Value::Null, "it is asked again");
        finds(&web, &id, Seen { tries: TRIES, ..Seen::default() }).await;
        assert_eq!(read(&owner).await["search"]["failed"], true);

        let leak = Leak { name: "PAY_KEY".to_owned(), path: "/app.js".to_owned() };
        finds(&web, &id, Seen { files: 3, leaks: vec![leak], ..Seen::default() }).await;
        let search = read(&owner).await["search"].clone();
        assert_eq!((&search["found"], &search["files"]), (&json!(true), &json!(3)));
        assert_eq!(search["leaks"], json!([{ "env_var": "PAY_KEY", "path": "/app.js" }]));
        sees_no_env(&web, &team).await;
        let member = web.session(&team.member).await;
        let search = read(&member).await["search"].clone();
        assert_eq!((&search["found"], &search["leaks"]), (&json!(true), &Value::Null));
        web.call(&member, &put, on.clone()).await.fails(403, "forbidden");

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &put, on).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
        web.call(&owner, &put, json!({ "on": false })).await.is(200);
        assert_eq!(read(&owner).await["search"], Value::Null);
    })
    .await;
}
