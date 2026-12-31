//! The switch that lets pushes wait for their tests. How they wait is tested in `crates/engine`.

mod common;

use common::Web;
use podnest_actions::{
    areas::deploy_waits::{Held, HeldState, Test, save_held},
    testing::Team,
};
use podnest_db::testing::both;
use serde_json::{Value, json};

async fn app(web: &Web, owner: &str, team: &Team) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new =
        json!({ "environment_id": environments["items"][0]["id"], "name": "Web", "kind": "app" });
    let made = web.call(owner, "POST /services", new).await.is(200);
    made["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_app_shows_what_waits_and_why() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team).await;
        let (get, put) =
            (format!("GET /services/{id}/deploy-wait"), format!("PUT /services/{id}/deploy-wait"));
        let off = json!({ "possible": false, "on": false, "without_tests": false, "held": null });
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), off);
        // It does not come from GitHub.
        web.call(&owner, &put, json!({ "on": true })).await.is(409);
        web.call(&owner, &put, json!({ "on": false })).await.is(200);
        web.call(&owner, "GET /services/svc_none/deploy-wait", Value::Null).await.is(404);

        let held = Held {
            commit: "95dcfa3633004da0049d3d0fa03f80589cbcaf31".into(),
            message: Some("Fix cart".into()),
            since: 1,
            state: HeldState::NoTests,
            tests: vec![Test { name: "unit".into(), url: None }],
            problem: None,
            until: None,
            after: 0,
            passed: None,
        };
        save_held(&web.cx, &id, Some(&held)).await.unwrap();
        let shown = web.call(&owner, &get, Value::Null).await.is(200);
        assert_eq!(
            shown["held"],
            json!({
                "commit": held.commit, "message": "Fix cart", "since": 1, "state": "no_tests",
                "tests": [{ "name": "unit", "url": null }], "problem": null, "until": null,
            })
        );
    })
    .await;
}
