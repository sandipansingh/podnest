mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

const FILE: &str =
    "services:\n  web:\n    image: shop:1\n    ports: ['80']\n    environment: [ 'KEY=sesame' ]\n";

#[tokio::test]
async fn a_project_is_pasted_in_changed_and_deleted() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "name": "My Shop",
            "compose": FILE,
            "env": { "TOKEN": "hunter2" },
            "files": { "conf/a": "swordfish" },
            "web": [{ "service": "web", "port": 80 }],
        });
        let wrong = json!({ "compose": "services: { web: { image: x, privileged: true } }" });
        let mut refused = new.clone();
        refused.as_object_mut().unwrap().extend(wrong.as_object().unwrap().clone());
        let why = web.call(&owner, "POST /compose", refused).await.fails(400, "invalid");
        assert!(why.contains("privileged"), "{why}");
        let plan = web.call(&owner, "POST /compose?plan=true", new.clone()).await.is(200);
        assert_eq!(plan["change"]["after"]["images"]["web"], "shop:1", "{plan}");
        let made = web.call(&owner, "POST /compose", new).await.is(200);
        let id = made["id"].as_str().unwrap();

        let service = web.call(&owner, &format!("GET /services/{id}"), Value::Null).await.is(200);
        assert_eq!((&service["kind"], &service["slug"]), (&json!("compose"), &json!("my-shop")));
        assert_eq!(service["settings"]["web"][0]["port"], 80);
        web.call(&owner, &format!("POST /services/{id}/deploys"), json!({})).await.is(200);
        let edit = json!({ "name": "Shop", "memory_mb": 512 });
        web.call(&owner, &format!("PATCH /compose/{id}"), edit).await.is(200);

        // No plain read shows what may hold a password, sealed or not.
        for line in [
            format!("GET /services/{id}"),
            "GET /services".to_owned(),
            format!("GET /deploys?service_id={id}"),
            "GET /audit-events".to_owned(),
        ] {
            let text = web.call(&owner, &line, Value::Null).await.text;
            for word in ["hunter2", "sesame", "swordfish", "sealed"] {
                assert!(!text.contains(word), "{line} shows {word}: {text}");
            }
        }
        // Whoever may change it can ask for the file. That is written down.
        let show = format!("POST /compose/{id}/show");
        let shown = web.call(&owner, &show, Value::Null).await.is(200);
        assert_eq!(
            (&shown["compose"], &shown["files"]["conf/a"]),
            (&json!(FILE), &json!("swordfish"))
        );
        let member = web.session(&team.member).await;
        web.call(&member, &show, Value::Null).await.fails(403, "forbidden");
        let events = web.call(&owner, "GET /audit-events", Value::Null).await.text;
        assert!(events.contains("compose.show") && !events.contains("swordfish"));

        for step in ["restart", "stop", "start"] {
            web.call(&owner, &format!("POST /services/{id}/{step}"), Value::Null).await.is(200);
            let line = format!("GET /services/{id}");
            let service = web.call(&owner, &line, Value::Null).await.is(200);
            assert_eq!(service["settings"]["stopped"], step == "stop");
        }

        let hook = format!("POST /services/{id}/deploy-hooks");
        let hook = web.call(&owner, &hook, json!({ "name": "CI" })).await.is(200);
        let (_, path) = hook["url"].as_str().unwrap().split_once("/api/v1").unwrap();
        let hook = format!("POST {path}");
        web.call("", &hook, json!({ "message": "From CI" })).await.is(200);
        let line = format!("GET /deploys?service_id={id}");
        let deploys = web.call(&owner, &line, Value::Null);
        assert_eq!(deploys.await.is(200)["items"][0]["commit_message"], "From CI");

        web.call(&owner, &format!("DELETE /compose/{id}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET /services/{id}"), Value::Null).await.fails(404, "not_found");
    })
    .await;
}
