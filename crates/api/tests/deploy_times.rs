//! The addresses for the times when an app is deployed. The rules are tested in `actions`.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

const HOUR: i64 = 60 * 60 * 1000;

/// Every day but the hour that is two hours away, so that it is quiet now.
fn quiet_now(now: i64) -> Value {
    let hour = |plus: i64| format!("{:02}:00", (now / HOUR + plus) % 24);
    let quiet = [json!({ "days": [1, 2, 3, 4, 5, 6, 7], "from": hour(3), "until": hour(2) })];
    json!({ "times": { "time_zone": "UTC", "quiet": quiet } })
}

#[tokio::test]
async fn a_deploy_waits_can_be_started_and_one_can_be_planned() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Web",
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let app = web.call(&owner, "POST /services", new).await.is(200);
        let app = app["id"].as_str().unwrap().to_owned();
        let go = async |line: &str, body: Value| {
            let line = line.replace("{app}", &format!("/services/{app}"));
            web.call(&owner, &line, body).await
        };
        let read = async || go("GET {app}/deploy-times", Value::Null).await.is(200);
        let empty = json!({ "times": null, "opens_at": null, "waiting": null, "planned": null });
        assert_eq!(read().await, empty);

        let now = web.cx.clock.now_ms();
        let quiet = quiet_now(now);
        go("PUT {app}/deploy-times", quiet.clone()).await.is(200);
        let made = go("POST {app}/deploys", json!({})).await.is(200);
        let shown = read().await;
        assert_eq!(shown["times"], quiet["times"]);
        assert_eq!(shown["waiting"]["deploy_id"], made["id"]);
        assert_eq!(shown["waiting"]["number"], 1);
        assert_eq!(shown["waiting"]["starts_at"], shown["opens_at"]);
        assert!(shown["opens_at"].as_i64().unwrap() > now + HOUR);

        let start = json!({ "deploy_id": made["id"] });
        go("POST {app}/deploy-times/start-now", start.clone()).await.is(200);
        assert_eq!(read().await["waiting"], Value::Null);
        go("POST {app}/deploy-times/start-now", start).await.fails(409, "conflict");

        let plan = |at: i64| json!({ "at": at });
        go("POST {app}/planned-deploy", plan(now + 5 * HOUR)).await.fails(400, "invalid");
        let at = shown["opens_at"].as_i64().unwrap();
        go("POST {app}/planned-deploy", plan(at)).await.is(200);
        let planned = &read().await["planned"];
        assert_eq!((&planned["at"], &planned["actor_id"]), (&json!(at), &json!(team.owner.id)));

        // Someone from another team learns nothing.
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        for line in ["GET {app}/deploy-times", "DELETE {app}/planned-deploy"] {
            let line = line.replace("{app}", &format!("/services/{app}"));
            web.call(&stranger, &line, Value::Null).await.is(404);
        }

        go("DELETE {app}/planned-deploy", Value::Null).await.is(200);
        go("PUT {app}/deploy-times", json!({ "times": null })).await.is(200);
        assert_eq!(read().await, empty);
    })
    .await;
}
