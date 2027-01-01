//! The switch that tries the command before going live on a copy of the database first. How it is
//! tried is tested in `crates/engine`.

mod common;

use common::Web;
use podnest_actions::areas::rehearsal::{Rehearsal, RehearsalState, end, rehearse_later};
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn an_app_shows_the_switch_and_the_newest_try() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let environment = &environments["items"][0]["id"];
        let new = json!({ "environment_id": environment, "name": "Web", "kind": "app" });
        let made = web.call(&owner, "POST /services", new).await.is(200);
        let id = made["id"].as_str().unwrap();
        let (get, put) = (
            format!("GET /services/{id}/database-rehearsal"),
            format!("PUT /services/{id}/database-rehearsal"),
        );
        let now = web.call(&owner, &get, Value::Null).await.is(200);
        assert_eq!(now, json!({ "on": false, "last": null }));
        web.call(&owner, &put, json!({ "on": true })).await.is(200);
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200)["on"], true);
        let nobody = "GET /services/svc_none/database-rehearsal";
        web.call(&owner, nobody, Value::Null).await.is(404);

        let mut tried = Rehearsal {
            deploy_id: "dep_gone".into(),
            deploy_number: 7,
            database_id: "svc_db".into(),
            database: "Orders".into(),
            backup_id: "bak_1".into(),
            state: RehearsalState::Waiting,
            took_ms: None,
            reason: None,
        };
        rehearse_later(&web.cx, id, podnest_actions::LOCAL_SERVER, &tried).await.unwrap();
        // Its deploy does not run any more, so nothing is tried either.
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200)["last"], Value::Null);
        tried.state = RehearsalState::Failed;
        tried.took_ms = Some(1500);
        tried.reason = Some("it wrote: private words".into());
        end(&web.cx, id, &tried).await.unwrap();
        let last = &web.call(&owner, &get, Value::Null).await.is(200)["last"];
        assert_eq!((&last["state"], &last["database"]), (&json!("failed"), &json!("Orders")));
        assert_eq!(last["took_ms"], 1500);
        assert!(!last.to_string().contains("private words"), "{last}");
    })
    .await;
}
