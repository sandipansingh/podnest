//! Apps from a pasted Dockerfile, as the dashboard and other programs use them.
mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

const ONE: &str = "FROM alpine\nENV KEY=hunter2\n";
const TWO: &str = "FROM alpine\nENV KEY=swordfish\n";

#[tokio::test]
async fn a_dockerfile_is_pasted_shown_and_kept_with_each_version() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let environment = &environments["items"][0]["id"];
        let new = json!({ "environment_id": environment, "kind": "app", "name": "web",
            "dockerfile": ONE });
        let plan = web.call(&owner, "POST /services?plan=true", new.clone()).await.is(200);
        assert!(!plan.to_string().contains("hunter2"), "{plan}");
        let made = web.call(&owner, "POST /services", new).await.is(200);
        let id = made["id"].as_str().unwrap();
        let wrong = json!({ "environment_id": environment, "kind": "database", "name": "db",
            "database": { "engine": "postgres" }, "dockerfile": ONE });
        web.call(&owner, "POST /services", wrong).await.fails(400, "invalid");

        let service = web.call(&owner, &format!("GET /services/{id}"), Value::Null).await.is(200);
        assert_eq!(service["source"]["kind"], "inline");
        let line = format!("POST /services/{id}/deploys");
        let first = web.call(&owner, &line, json!({})).await.is(200);
        let first = web.call(&owner, &format!("GET /deploys/{}", first["id"].as_str().unwrap()), Value::Null);
        let first = first.await.is(200);
        assert_eq!(first["pasted"], true);

        let change = format!("PATCH /services/{id}");
        let copy = json!({ "dockerfile": "FROM alpine\nCOPY a /a" });
        web.call(&owner, &change, copy).await.fails(400, "invalid");
        web.call(&owner, &change, json!({ "dockerfile": TWO })).await.is(200);

        for line in [
            format!("GET /services/{id}"),
            "GET /services".to_owned(),
            format!("GET /deploys?service_id={id}"),
            "GET /audit-events".to_owned(),
            format!("GET /projects/{project}/export"),
            format!("GET /projects/{project}/export?format=compose"),
        ] {
            let text = web.call(&owner, &line, Value::Null).await.text;
            for word in ["hunter2", "swordfish", "\"dockerfile\":\"v"] {
                assert!(!text.contains(word), "{line} shows {word}: {text}");
            }
        }

        let show = format!("POST /services/{id}/dockerfile/show");
        let now = web.call(&owner, &show, json!({})).await.is(200);
        assert_eq!(now["dockerfile"], TWO);
        let then = web.call(&owner, &show, json!({ "deploy_id": first["id"] })).await.is(200);
        assert_eq!(then["dockerfile"], ONE);
        let member = web.session(&team.member).await;
        web.call(&member, &show, json!({})).await.fails(403, "forbidden");
        let events = web.call(&owner, "GET /audit-events", Value::Null).await.text;
        assert!(events.contains("services.show_dockerfile"));
        assert!(!events.contains("hunter2") && !events.contains("swordfish"));

        // The export says that it is left out, and the import does too.
        let line = format!("GET /projects/{project}/export");
        let file = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({ "team_id": team.id, "name": "Second", "export": file });
        let seen = web.call(&owner, "POST /projects/import?plan=true", new.clone()).await.is(200);
        assert!(seen.to_string().contains("Its pasted Dockerfile is not in the file"), "{seen}");
        web.call(&owner, "POST /projects/import", new).await.is(200);
    })
    .await;
}
