//! A risky change by an AI waits as a plan until a person decides.

mod common;

use std::time::Duration;

use common::{Reply, Web, request};
use podnest_actions::testing::Team;
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    entities::{api_keys, plans},
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

/// Makes a key of the owner that may do everything, or everything in one project.
async fn new_key(web: &Web, team: &Team, project_id: Option<&str>) -> String {
    let token = guard::new_token("pod_").unwrap();
    let tx = web.cx.db.begin_write().await.unwrap();
    api_keys::Entity::insert(api_keys::ActiveModel {
        id: Set(new_id("key")),
        team_id: Set(team.id.clone()),
        user_id: Set(team.owner.id.clone()),
        name: Set("test".to_owned()),
        token_hash: Set(guard::hash_token(&token)),
        permissions: Set(Json(json!(["*"]))),
        project_id: Set(project_id.map(str::to_owned)),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    token
}

async fn with_key(web: &Web, token: &str, mcp: bool, line: &str, body: Value) -> Reply {
    let mut request = request("", line, body);
    let headers = request.headers_mut();
    headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
    if mcp {
        headers.insert("x-podnest-client", "mcp".parse().unwrap());
    }
    web.send(request).await
}

async fn ask(web: &Web, token: &str, line: &str, body: Value) -> String {
    let waiting = with_key(web, token, true, line, body).await.is(202);
    waiting["plan_id"].as_str().unwrap().to_owned()
}

fn ids(page: &Value) -> Vec<&str> {
    page["items"].as_array().unwrap().iter().map(|plan| plan["id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn no_key_decides_a_plan() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let (ai, other) = (new_key(&web, &team, None).await, new_key(&web, &team, None).await);
        let plan = ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await;

        for decision in ["approve", "reject"] {
            let line = format!("POST /plans/{plan}/{decision}");
            for token in [&ai, &other] {
                // Leaving out the name of the MCP server does not help either.
                for mcp in [true, false] {
                    let reply = with_key(&web, token, mcp, &line, Value::Null).await;
                    reply.fails(403, "forbidden");
                }
            }
        }
        web.call(&owner, &format!("GET /projects/{project}"), Value::Null).await.is(200);
        let left = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(left["state"], "waiting");
    })
    .await;
}

#[tokio::test]
async fn an_approved_plan_does_what_it_showed_and_can_be_undone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let edit = json!({ "values": { "name": "Our server" } });
        let plan = ask(&web, &ai, "PATCH /settings", edit).await;

        let shown = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(shown["action"], "settings.change");
        assert_eq!(shown["actor_type"], "mcp");
        assert!(shown["preview"]["after"].to_string().contains("Our server"), "{shown}");
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({}));

        let approve = format!("POST /plans/{plan}/approve");
        let done = web.call(&owner, &approve, Value::Null).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({ "name": "Our server" }));

        // The AI finds out what became of it.
        let line = format!("GET /plans/{plan}");
        let after = with_key(&web, &ai, true, &line, Value::Null).await.is(200);
        assert_eq!(after["state"], "approved");
        assert_eq!(after["decided_by"], json!(team.owner.id));

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({}));
    })
    .await;
}

#[tokio::test]
async fn a_plan_is_refused_if_something_changed_since() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let name = |name: &str| json!({ "values": { "name": name } });
        let plan = ask(&web, &ai, "PATCH /settings", name("From the AI")).await;
        web.call(&owner, "PATCH /settings", name("From a person")).await.is(200);

        let approve = format!("POST /plans/{plan}/approve");
        let message = web.call(&owner, &approve, Value::Null).await.fails(409, "conflict");
        assert!(message.contains("changed since"), "{message}");
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({ "name": "From a person" }));
        let after = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(after["state"], "failed");
        // Not even when everything is as it was again.
        web.call(&owner, "PATCH /settings", json!({ "values": { "name": null } })).await.is(200);
        web.call(&owner, &approve, Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_old_plan_is_over_before_anyone_touches_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let plan = ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await;

        team.clock.advance(Duration::from_secs(24 * 60 * 60));
        let owner = web.session(&team.owner).await;
        let row = plans::Entity::find_by_id(&plan).one(db.read()).await.unwrap().unwrap();
        assert_eq!(serde_json::to_value(row.state).unwrap(), "waiting");
        let one = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(one["state"], "expired");
        let waiting = web.call(&owner, "GET /plans?state=waiting", Value::Null).await.is(200);
        assert_eq!(ids(&waiting), Vec::<&str>::new());
        let expired = web.call(&owner, "GET /plans?state=expired", Value::Null).await.is(200);
        assert_eq!(ids(&expired), [&plan]);

        let approve = format!("POST /plans/{plan}/approve");
        web.call(&owner, &approve, Value::Null).await.fails(409, "conflict");
        web.call(&owner, &format!("GET /projects/{project}"), Value::Null).await.is(200);
        // The same after the state was written down.
        let expired = web.call(&owner, "GET /plans?state=expired", Value::Null).await.is(200);
        assert_eq!(ids(&expired), [&plan]);
    })
    .await;
}

#[tokio::test]
async fn plans_are_listed_by_state_and_page() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let mut plans = Vec::new();
        for name in ["A", "B", "C"] {
            let project = web.new_project(&owner, &team, name).await;
            plans.push(ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await);
        }
        let reject = format!("POST /plans/{}/reject", plans[1]);
        web.call(&owner, &reject, Value::Null).await.is(200);

        let all = web.call(&owner, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&all), [&plans[2], &plans[1], &plans[0]]);
        let rejected = web.call(&owner, "GET /plans?state=rejected", Value::Null).await.is(200);
        assert_eq!(ids(&rejected), [&plans[1]]);
        let first = web.call(&owner, "GET /plans?state=waiting&limit=1", Value::Null).await.is(200);
        assert_eq!(ids(&first), [&plans[2]]);
        let next = first["next"].as_str().unwrap();
        let line = format!("GET /plans?state=waiting&limit=1&after={next}");
        let second = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(ids(&second), [&plans[0]]);
        web.call(&owner, "GET /plans?state=nope", Value::Null).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_plan_is_seen_by_its_team_and_by_the_key_that_made_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let ai = new_key(&web, &team, Some(&project)).await;
        let second = new_key(&web, &team, Some(&project)).await;
        let plan = ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await;
        let line = format!("GET /plans/{plan}");

        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        for decision in ["approve", "reject"] {
            let line = format!("POST /plans/{plan}/{decision}");
            web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        }
        let list = web.call(&stranger, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&list), Vec::<&str>::new());

        with_key(&web, &ai, true, &line, Value::Null).await.is(200);
        with_key(&web, &second, true, &line, Value::Null).await.fails(403, "forbidden");
        let list = with_key(&web, &second, true, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&list), Vec::<&str>::new());
        web.call(&owner, "GET /plans/plan_nope", Value::Null).await.fails(404, "not_found");
    })
    .await;
}
