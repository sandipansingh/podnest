//! Moving a project to another team through the API.
mod common;

use common::Web;
use podnest_actions::{ROLE_OWNER, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    entities::members,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

#[tokio::test]
async fn a_project_moves_and_the_old_team_sees_nothing_of_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let client = Team::add(&web.cx, "client").await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        let production = list["items"][0]["id"].as_str().unwrap().to_owned();
        let new = json!({ "environment_id": production, "kind": "app", "name": "web",
            "source": { "kind": "image", "repo": "nginx" } });
        let app = web.call(&owner, "POST /services", new).await.is(200);
        let app = app["id"].as_str().unwrap().to_owned();

        let line = format!("/projects/{project}/team-move");
        let look = format!("GET {line}?team_id={}", client.id);
        let new = json!({ "team_id": client.id });
        // The other team is unknown to someone who is not in it.
        web.call(&owner, &look, Value::Null).await.is(404);
        web.call(&owner, &format!("POST {line}"), new.clone()).await.is(404);
        web.call(&owner, &format!("POST {line}/prepare"), new.clone()).await.is(404);

        let tx = db.begin_write().await.unwrap();
        members::Entity::insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(client.id.clone()),
            user_id: Set(team.owner.id.clone()),
            role_id: Set(ROLE_OWNER.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let seen = web.call(&owner, &look, Value::Null).await.is(200);
        assert_eq!((&seen["blockers"], &seen["prepare"]), (&json!([]), &Value::Null));
        assert!(seen["warnings"].as_array().is_some_and(|all| !all.is_empty()));
        // There is nothing to clean up.
        web.call(&owner, &format!("POST {line}/prepare"), new.clone()).await.is(409);

        let plan = format!("POST {line}?plan=true");
        let plan = web.call(&owner, &plan, new.clone()).await.is(200);
        assert_eq!(plan["change"]["after"]["team"], "client");
        let moved = web.call(&owner, &format!("POST {line}"), new).await.is(200);

        let old = web.session(&team.admin).await;
        let theirs = web.session(&client.admin).await;
        for path in [
            format!("/projects/{project}"),
            format!("/environments/{production}"),
            format!("/services/{app}"),
            format!("/services/{app}/ports"),
            format!("/services/{app}/logs"),
        ] {
            web.call(&old, &format!("GET {path}"), Value::Null).await.is(404);
        }
        for list in ["deploys", "domains", "backups"] {
            let line = format!("GET /{list}?service_id={app}");
            let seen = web.call(&old, &line, Value::Null).await;
            assert!(
                seen.status == 404 || seen.json()["items"] == json!([]),
                "{list}: {}",
                seen.text
            );
        }
        web.call(&theirs, &format!("GET /services/{app}"), Value::Null).await.is(200);
        let list = web.call(&old, "GET /projects", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));

        let undo = format!("POST /audit-events/{}/undo", moved["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, json!({})).await.is(200);
        web.call(&old, &format!("GET /projects/{project}"), Value::Null).await.is(200);
        web.call(&theirs, &format!("GET /projects/{project}"), Value::Null).await.is(404);
    })
    .await;
}
