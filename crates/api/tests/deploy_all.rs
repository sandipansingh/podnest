//! Deploying everything in an environment through the API.
mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn an_environment_is_deployed_at_once() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        let environment = list["items"][0]["id"].as_str().unwrap();
        let image = json!({ "kind": "image", "repo": "nginx" });
        for (name, source) in [("web", &image), ("api", &image), ("empty", &Value::Null)] {
            let new = json!({ "environment_id": environment, "kind": "app", "name": name,
                "source": source });
            web.call(&owner, "POST /services", new).await.is(200);
        }

        let member = web.session(&team.member).await;
        let line = format!("POST /environments/{environment}/deploys");
        let seen = web.call(&member, &format!("{line}?plan=true"), json!({})).await.is(200);
        assert_eq!(seen["change"]["after"]["deploys"], json!(["web", "api"]));
        let reason = "Choose first where the code of this service comes from.";
        let warning = format!("\"empty\" is left out. {reason}");
        assert_eq!(seen["change"]["warnings"], json!([warning]));

        let done = web.call(&member, &line, json!({ "only_not_live": true })).await.is(200);
        assert!(done["audit_event_id"].is_string());
        assert_eq!(done["skipped"][0]["name"], "empty");
        assert_eq!(done["skipped"][0]["reason"], reason);
        for one in done["started"].as_array().unwrap() {
            let line = format!("GET /deploys/{}", one["deploy_id"].as_str().unwrap());
            let deploy = web.call(&member, &line, Value::Null).await.is(200);
            assert_eq!(deploy["service_id"], one["service_id"]);
            assert_eq!(
                (&deploy["state"], &deploy["trigger"]),
                (&json!("queued"), &json!("manual"))
            );
        }
        assert_eq!(done["started"].as_array().unwrap().len(), 2);
    })
    .await;
}
