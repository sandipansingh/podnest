//! The MCP server against Podnest's real API, on both databases.

mod common;

use common::{Ai, ai_key, data, serve, with_current_key};
use podnest_actions::testing::Team;
use podnest_api::{EngineClient, app, guard};
use podnest_core::Config;
use podnest_db::{
    Db,
    entities::{api_keys, audit_events, plans, projects},
    kinds::PlanState,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, QueryOrder},
    testing::both,
};
use reqwest::Method;
use serde_json::{Value, json};

const TOKEN: &str = "pod_test";

struct Podnest {
    cx: podnest_actions::Cx,
    team: Team,
    ai: Ai,
    url: String,
}

impl Podnest {
    /// Calls the API like a program that the AI wrote, past the MCP server.
    async fn directly(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        let request = reqwest::Client::new()
            .request(method, format!("{}/api/v1{path}", self.url))
            .bearer_auth(TOKEN)
            .json(&body);
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    async fn start(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let tx = cx.db.begin_write().await.unwrap();
        let key = api_keys::Entity::find_by_id(&team.key.id).one(&*tx).await.unwrap().unwrap();
        let mut key = key.into_active_model();
        key.token_hash = Set(guard::hash_token(TOKEN));
        key.for_ai = Set(true);
        key.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let config = Config::default();
        let router = app(cx.clone(), EngineClient::new(&config.engine_socket), &config).0;
        let mut current = ai_key();
        current["team_id"] = json!(team.id);
        let url = serve(with_current_key(router, current)).await;
        let ai = Ai::connect(&url, TOKEN).await;
        Self { cx, team, ai, url }
    }

    async fn new_project(&self, name: &str) -> String {
        let made = self.ai.ok(
            "make_change",
            json!({
                "operation": "POST /projects",
                "body": { "team_id": self.team.id, "name": name },
            }),
        );
        data(&made.await)["id"].as_str().unwrap().to_owned()
    }

    /// The ID of what a change made. If the change has to wait, the owner approves it.
    async fn id_after_approval(&self, answer: &str) -> String {
        let mut made = data(answer);
        if let Some(plan) = made["plan_id"].as_str() {
            let done = podnest_actions::approve(&self.cx, &self.team.owner, plan).await.unwrap();
            let podnest_actions::Outcome::Done { value, .. } = done else { panic!("{done:?}") };
            made = value;
        }
        made["id"].as_str().unwrap().to_owned()
    }

    async fn is_deleted(&self, id: &str) -> bool {
        let row = projects::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap();
        row.unwrap().deleted_at.is_some()
    }
}

#[tokio::test]
async fn an_ai_reads_and_makes_a_harmless_change() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let id = podnest.new_project("Shop").await;
        let one = podnest
            .ai
            .ok(
                "read",
                json!({
            "operation": "GET /projects/{id}", "path": { "id": id } }),
            )
            .await;
        assert_eq!(data(&one)["name"], "Shop");
        let list = podnest
            .ai
            .ok(
                "read",
                json!({
            "operation": "GET /projects", "query": { "limit": 1 } }),
            )
            .await;
        assert_eq!(data(&list)["items"].as_array().unwrap().len(), 1);

        let last = audit_events::Entity::find().order_by_desc(audit_events::Column::Sequence);
        let last = last.one(podnest.cx.db.read()).await.unwrap().unwrap();
        assert_eq!((&*last.action, &*last.actor_type), ("projects.create", "mcp"));
    })
    .await;
}

#[tokio::test]
async fn preparing_a_change_does_nothing() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let id = podnest.new_project("Shop").await;
        let delete = json!({ "operation": "DELETE /projects/{id}", "path": { "id": id } });
        let shown = podnest.ai.ok("preview_change", delete).await;
        assert_eq!(data(&shown)["change"]["before"]["name"], "Shop");
        assert!(shown.contains("Nothing was changed"), "{shown}");
        assert!(!podnest.is_deleted(&id).await);
        assert_eq!(plans::Entity::find().all(podnest.cx.db.read()).await.unwrap(), []);
    })
    .await;
}

#[tokio::test]
async fn a_risky_change_waits_until_a_person_approves_it() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let id = podnest.new_project("Shop").await;
        let delete = json!({ "operation": "DELETE /projects/{id}", "path": { "id": id } });
        let waiting = podnest.ai.ok("make_change", delete).await;
        assert!(waiting.contains("Nothing was done yet"), "{waiting}");
        assert!(waiting.contains("dashboard"), "{waiting}");
        let plan = data(&waiting)["plan_id"].as_str().unwrap().to_owned();
        assert!(!podnest.is_deleted(&id).await);

        for tool in ["make_change", "preview_change", "read"] {
            for verb in ["approve", "reject"] {
                let call = json!({
                    "operation": format!("POST /plans/{{id}}/{verb}"), "path": { "id": plan } });
                podnest.ai.fails(tool, call).await;
            }
        }
        let plans_left = podnest.ai.ok("read", json!({ "operation": "GET /plans" })).await;
        assert_eq!(data(&plans_left)["items"][0]["state"], "waiting");
        assert!(!podnest.is_deleted(&id).await);

        podnest_actions::approve(&podnest.cx, &podnest.team.owner, &plan).await.unwrap();
        assert!(podnest.is_deleted(&id).await);
        let row = plans::Entity::find_by_id(&plan).one(podnest.cx.db.read()).await.unwrap();
        assert_eq!(row.unwrap().state, PlanState::Approved);
    })
    .await;
}

#[tokio::test]
async fn undoing_can_need_approval_too() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let made = podnest
            .ai
            .ok(
                "make_change",
                json!({
            "operation": "POST /projects",
            "body": { "team_id": podnest.team.id, "name": "Shop" } }),
            )
            .await;
        let made = data(&made);
        let undo = json!({
            "operation": "POST /audit-events/{id}/undo",
            "path": { "id": made["audit_event_id"] } });
        // It has no preview, so asking for one must not run it.
        podnest.ai.fails("preview_change", undo.clone()).await;
        let waiting = podnest.ai.ok("make_change", undo).await;
        assert!(waiting.contains("Nothing was done yet"), "{waiting}");
        assert!(!podnest.is_deleted(made["id"].as_str().unwrap()).await);
    })
    .await;
}

#[tokio::test]
async fn a_change_can_hide_neither_as_reading_nor_in_the_address() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let ai = &podnest.ai;
        let id = podnest.new_project("Shop").await;
        let delete = json!({ "operation": "DELETE /projects/{id}", "path": { "id": id } });
        let refused = ai.fails("read", delete).await;
        assert!(refused.contains("make_change"), "{refused}");

        for wrong in ["..", ".", "", "x/../../plans", "%2e%2e"] {
            let read = json!({ "operation": "GET /projects/{id}", "path": { "id": wrong } });
            ai.fails("read", read).await;
        }
        // `plan` decides whether something happens, so only the choice of tool may set it.
        for tool in ["preview_change", "make_change"] {
            let call = json!({ "operation": "DELETE /projects/{id}", "path": { "id": id },
                "query": { "plan": false } });
            let refused = ai.fails(tool, call).await;
            assert!(refused.contains("plan"), "{refused}");
        }
        assert!(!podnest.is_deleted(&id).await);
        assert_eq!(plans::Entity::find().all(podnest.cx.db.read()).await.unwrap(), []);
    })
    .await;
}

#[tokio::test]
async fn errors_and_planned_operations_are_said_plainly() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let wrong = json!({ "operation": "POST /projects",
            "body": { "team_id": podnest.team.id, "name": 5 } });
        let error = podnest.ai.fails("make_change", wrong).await;
        assert_eq!(data(&error)["error"]["field"], "name");

        let none = podnest.ai.fails("read", json!({ "operation": "GET /nope" })).await;
        assert!(none.contains("list_operations"), "{none}");
        let missing = podnest.ai.fails("read", json!({ "operation": "GET /projects/{id}" })).await;
        assert!(missing.contains("id"), "{missing}");
        let all = podnest.ai.ok("list_operations", json!({})).await;
        assert!(all.contains("DELETE /projects/{id}"), "{all}");
        let planned = all.lines().find(|line| line.contains("(not built yet)"));
        if let Some(name) = planned.filter(|line| line.starts_with("GET ")) {
            let name = name.split(": ").next().unwrap();
            let path: Value = json!({ "id": "x", "slug": "x", "item": "x" });
            let (error, failed) =
                podnest.ai.call("read", json!({ "operation": name, "path": path })).await;
            assert!(failed && error.contains("not built yet"), "{error}");
        }
    })
    .await;
}

/// The server holds a risky change back, not this program.
#[tokio::test]
async fn an_ai_that_goes_past_the_mcp_server_needs_approval_too() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let id = podnest.new_project("Shop").await;
        let (status, waiting) =
            podnest.directly(Method::DELETE, &format!("/projects/{id}"), Value::Null).await;
        assert_eq!(status, 202, "{waiting}");
        let plan = waiting["plan_id"].as_str().unwrap();
        for verb in ["approve", "reject"] {
            let path = format!("/plans/{plan}/{verb}");
            assert_eq!(podnest.directly(Method::POST, &path, Value::Null).await.0, 403);
        }
        let settings = json!({ "values": { "mcp.allowed_actions": ["projects.delete"] } });
        assert_eq!(podnest.directly(Method::PATCH, "/settings", settings).await.0, 202);
        assert!(!podnest.is_deleted(&id).await);
    })
    .await;
}

#[tokio::test]
async fn an_ai_sets_up_an_app_and_never_reads_its_secrets() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let ai = &podnest.ai;
        let project = podnest.new_project("Shop").await;
        let environments = ai.ok("read", json!({ "operation": "GET /environments" })).await;
        let environments = data(&environments);
        let environment = &environments["items"][0];
        assert_eq!(environment["project_id"], json!(project));

        let made = ai
            .ok(
                "make_change",
                json!({ "operation": "POST /services", "body": {
                    "environment_id": environment["id"], "kind": "app", "name": "web",
                    "source": { "kind": "image", "repo": "nginx", "root_dir": "",
                                "watch_paths": [] } } }),
            )
            .await;
        let service = podnest.id_after_approval(&made).await;
        let variable = json!({
            "operation": "POST /services/{id}/env-vars", "path": { "id": service },
            "body": { "name": "API_TOKEN", "value": "hunter2", "secret": true } });
        for tool in ["preview_change", "make_change"] {
            let text = ai.ok(tool, variable.clone()).await;
            assert!(!text.contains("hunter2"), "{text}");
        }
        for operation in ["GET /services/{id}/env-vars", "GET /services/{id}"] {
            let read = json!({ "operation": operation, "path": { "id": service } });
            let text = ai.ok("read", read).await;
            assert!(!text.contains("hunter2"), "{text}");
        }
        let delete = json!({ "operation": "DELETE /services/{id}", "path": { "id": service } });
        let waiting = ai.ok("make_change", delete).await;
        assert!(waiting.contains("Nothing was done yet"), "{waiting}");
    })
    .await;
}
