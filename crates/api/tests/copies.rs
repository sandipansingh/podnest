//! Copying and moving through the API.
mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn projects_environments_and_services_are_copied_and_moved() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        let production = list["items"][0]["id"].as_str().unwrap().to_owned();
        let new = json!({ "environment_id": production, "kind": "app", "name": "web",
            "source": { "kind": "image", "repo": "nginx" } });
        let app = web.call(&owner, "POST /services", new).await.is(200);
        let app = app["id"].as_str().unwrap().to_owned();

        let line = format!("POST /projects/{project}/duplicate");
        let plan = format!("{line}?plan=true");
        let seen = web.call(&owner, &plan, json!({ "name": "Copy" })).await.is(200);
        assert_eq!(seen["change"]["after"]["services"], json!(["web"]));
        let copy = web.call(&owner, &line, json!({ "name": "Copy" })).await.is(200);
        assert!(copy["audit_event_id"].is_string());
        let line = format!("GET /projects/{}", copy["id"].as_str().unwrap());
        let copy = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!((&copy["name"], &copy["slug"]), (&json!("Copy"), &json!("copy")));

        let line = format!("POST /environments/{production}/duplicate");
        let staging = web.call(&owner, &line, json!({ "name": "staging" })).await.is(200);
        let staging = staging["id"].as_str().unwrap();
        let line = format!("POST /services/{app}/duplicate");
        let new = json!({ "name": "web two", "environment_id": staging });
        let second = web.call(&owner, &line, new).await.is(200);
        let second = second["id"].as_str().unwrap();
        let of = async |id: &str| {
            let service = web.call(&owner, &format!("GET /services/{id}"), Value::Null).await;
            service.is(200)["environment_id"].clone()
        };
        assert_eq!(of(second).await, staging);

        let line = format!("POST /services/{second}/change-environment");
        web.call(&owner, &line, json!({ "environment_id": production })).await.is(200);
        assert_eq!(of(second).await, json!(production));
    })
    .await;
}

#[tokio::test]
async fn a_service_shows_its_tags() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({ "environment_id": list["items"][0]["id"], "kind": "app", "name": "web" });
        let app = web.call(&owner, "POST /services", new).await.is(200);
        let new = json!({ "team_id": team.id, "name": "Shop", "color": "#1f6feb" });
        let tag = web.call(&owner, "POST /tags", new).await.is(200)["id"].clone();

        let line = format!("/services/{}/tags", app["id"].as_str().unwrap());
        let new = json!({ "tag_ids": [tag] });
        web.call(&owner, &format!("PUT {line}"), new).await.is(200);
        let member = web.session(&team.member).await;
        let tags = web.call(&member, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!(tags[0]["name"], "Shop");
        let list = web.call(&member, "GET /tags", Value::Null).await.is(200);
        assert_eq!((&list["items"][0], list["items"].as_array().unwrap().len()), (&tags[0], 1));
    })
    .await;
}
