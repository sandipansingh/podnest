mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn a_project_is_made_renamed_deleted_and_brought_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "My Shop!").await;
        let one = format!("/projects/{id}");
        let project = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&project["name"], &project["slug"]), (&json!("My Shop!"), &json!("my-shop")));
        assert!(project["created_at"].as_i64().unwrap() > 0);

        let edit = json!({ "name": "Store" });
        web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
        let done = web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        let list = web.call(&owner, "GET /projects", Value::Null).await.is(200);
        assert_eq!(list, json!({ "items": [], "next": null }));

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let list = web.call(&owner, "GET /projects", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["name"], "Store");
    })
    .await;
}

#[tokio::test]
async fn a_member_cannot_delete_a_project() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let id = web.new_project(&owner, &team, "Shop").await;
        let answer = web.call(&member, &format!("DELETE /projects/{id}"), Value::Null).await;
        assert!(answer.fails(403, "forbidden").contains("projects.delete"));
        web.call(&member, &format!("GET /projects/{id}"), Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn another_team_does_not_learn_that_a_project_exists() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let id = web.new_project(&owner, &team, "Shop").await;
        for (line, body) in [
            ("GET /projects/", Value::Null),
            ("DELETE /projects/", Value::Null),
            ("PATCH /projects/", json!({ "name": "Mine" })),
        ] {
            let real = web.call(&stranger, &format!("{line}{id}"), body.clone()).await;
            let fake = web.call(&stranger, &format!("{line}prj_none"), body).await;
            assert_eq!((real.status, &real.text), (404, &fake.text), "{line}");
        }
        let list = web.call(&stranger, "GET /projects", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn plan_true_changes_nothing() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;
        let line = format!("DELETE /projects/{id}?plan=true");
        let answer = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(answer["plan_id"], Value::Null);
        assert_eq!(answer["change"]["before"]["name"], "Shop");
        web.call(&owner, &format!("GET /projects/{id}"), Value::Null).await.is(200);
        // A typing mistake must never turn a look into a change.
        let line = format!("DELETE /projects/{id}?plan=yes");
        web.call(&owner, &line, Value::Null).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_long_list_comes_page_by_page() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for number in 0..5 {
            web.new_project(&owner, &team, &format!("p{number}")).await;
        }
        let (mut seen, mut line) = (Vec::new(), "GET /projects?limit=2".to_owned());
        for size in [2, 2, 1] {
            let page = web.call(&owner, &line, Value::Null).await.is(200);
            let items = page["items"].as_array().unwrap();
            assert_eq!(items.len(), size);
            seen.extend(items.iter().map(|item| item["id"].as_str().unwrap().to_owned()));
            match page["next"].as_str() {
                Some(next) => line = format!("GET /projects?limit=2&after={next}"),
                None => assert_eq!(size, 1),
            }
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 5);
    })
    .await;
}
