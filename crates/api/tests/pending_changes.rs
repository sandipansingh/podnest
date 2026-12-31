//! Who sees which of the changes that wait. What counts as one is tested in
//! `crates/actions/src/areas/pending_changes`.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_core::new_id;
use podnest_db::{
    entities::{members, roles, services},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

/// The path of an app whose newest version is live, and after which three things were changed.
async fn new_app(web: &Web, team: &Team, owner: &str) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"], "kind": "app", "name": "Web",
        "source": { "kind": "git", "repo": "https://git.example/shop.git" },
    });
    let made = web.call(owner, "POST /services", new).await.is(200);
    let id = made["id"].as_str().unwrap();
    let app = format!("/services/{id}");
    let deploy = web.call(owner, &format!("POST {app}/deploys"), json!({})).await.is(200);
    let tx = web.cx.db.begin_write().await.unwrap();
    let row = services::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.live_deploy_id = Set(Some(deploy["id"].as_str().unwrap().to_owned()));
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();

    team.clock.advance(std::time::Duration::from_secs(60));
    let change = json!({ "settings": { "memory_mb": 1024 } });
    web.call(owner, &format!("PATCH {app}"), change).await.is(200);
    for (name, value, secret) in [("KEY", "hunter2", true), ("PLAIN", "one", false)] {
        let var = json!({ "name": name, "value": value, "secret": secret });
        web.call(owner, &format!("POST {app}/env-vars"), var).await.is(200);
    }
    app
}

/// Gives the member only these permissions.
async fn only(web: &Web, team: &Team, permissions: &[&str]) {
    let tx = web.cx.db.begin_write().await.unwrap();
    let role = new_id("role");
    roles::Entity::insert(roles::ActiveModel {
        id: Set(role.clone()),
        team_id: Set(Some(team.id.clone())),
        name: Set(role.clone()),
        permissions: Set(Json(json!(permissions))),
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

#[tokio::test]
async fn the_changes_that_wait_are_read_without_a_secret() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        // An hour, because the clock moves.
        let app = new_app(&web, &team, &owner).await;
        let owner = web.session(&team.owner).await;
        let answer = web.call(&owner, &format!("GET {app}/pending-changes"), Value::Null).await;
        assert!(!answer.text.contains("hunter2"), "{}", answer.text);
        let all = answer.is(200);
        let by = json!({
            "actor_type": "person", "actor_id": team.owner.id, "actor_name": "role_owner",
            "at": web.cx.clock.now_ms(),
        });
        assert_eq!(
            all["changes"],
            json!([
                { "kind": "setting", "name": "memory_mb", "change": "changed", "before": 512,
                  "after": 1024, "secret": false, "by": by },
                { "kind": "env_var", "name": "KEY", "change": "added", "before": null,
                  "after": null, "secret": true, "by": by },
                { "kind": "env_var", "name": "PLAIN", "change": "added", "before": null,
                  "after": "one", "secret": false, "by": by },
            ])
        );
        assert_eq!((&all["hidden"], &all["on_its_way"]), (&json!(0), &json!(false)));
    })
    .await;
}

#[tokio::test]
async fn everybody_sees_only_what_they_may_read() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let app = new_app(&web, &team, &owner).await;
        let get = format!("GET {app}/pending-changes");
        let member = web.session(&team.member).await;
        let all = web.call(&member, &get, Value::Null).await.is(200);
        assert_eq!(all["changes"].as_array().unwrap().len(), 3);

        only(&web, &team, &["services.read"]).await;
        let answer = web.call(&member, &get, Value::Null).await;
        for hidden in ["KEY", "PLAIN", "role_owner", &team.owner.id] {
            assert!(!answer.text.contains(hidden), "{hidden}: {}", answer.text);
        }
        let all = answer.is(200);
        assert_eq!((all["changes"].as_array().unwrap().len(), &all["hidden"]), (1, &json!(2)));

        only(&web, &team, &["env_vars.read", "deploys.read"]).await;
        assert_ne!(web.call(&member, &get, Value::Null).await.status, 200);
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
    })
    .await;
}
