//! The MCP server against Podnest's real API, on both databases.
#![cfg(target_os = "linux")] // A whole Podnest runs in here.

mod common;

use common::{Ai, data, serve};
use podnest_actions::testing::Team;
use podnest_api::{EngineClient, app, guard};
use podnest_core::{Config, new_id};
use podnest_db::{
    Db,
    entities::{api_keys, audit_events, plans, projects, sessions},
    kinds::PlanState,
    sea_orm::{ActiveValue::Set, EntityTrait, QueryOrder},
    testing::both,
};
use podnest_mcp::Server;
use reqwest::Method;
use serde_json::{Value, json};

struct Podnest {
    cx: podnest_actions::Cx,
    team: Team,
    ai: Ai,
    key_id: String,
    key: String,
    /// Of the owner, signed in with a browser.
    cookie: String,
    url: String,
}

impl Podnest {
    /// Calls the API like a program that the AI wrote, past the MCP server.
    async fn directly(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        self.request(method, path, body, ("authorization", format!("Bearer {}", self.key))).await
    }

    /// Calls the API like the dashboard does for the owner.
    async fn as_owner(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        self.request(method, path, body, ("cookie", self.cookie.clone())).await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Value,
        (name, value): (&str, String),
    ) -> (u16, Value) {
        let request = reqwest::Client::new()
            .request(method, format!("{}/api/v1{path}", self.url))
            .header(name, value)
            .json(&body);
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    /// The owner makes the key in the dashboard, and an AI app gets it.
    async fn start(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let session = guard::new_token("").unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        sessions::Entity::insert(sessions::ActiveModel {
            id: Set(new_id("ses")),
            user_id: Set(team.owner.id.clone()),
            token_hash: Set(guard::hash_token(&session)),
            last_seen_at: Set(cx.clock.now_ms()),
            expires_at: Set(cx.clock.now_ms() + 600_000),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let config = Config::default();
        let router = app(cx.clone(), EngineClient::new(&config.engine_socket), &config).0;
        let url = serve(router).await;
        let client = reqwest::Client::new();
        let cookie = format!("{}={session}", guard::SESSION_COOKIE);
        let made = client
            .post(format!("{url}/api/v1/api-keys"))
            .header("cookie", &cookie)
            .json(&json!({
                "team_id": team.id, "name": "AI", "permissions": ["*"], "for_ai": true }))
            .send();
        let made: Value = made.await.unwrap().json().await.unwrap();
        let text = |name: &str| made[name].as_str().unwrap_or_else(|| panic!("{made}")).to_owned();
        let (key_id, key) = (text("id"), text("token"));
        let ai = Ai::connect(&url, &key).await;
        Self { cx, team, ai, key_id, key, cookie, url }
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
            let path = format!("/plans/{plan}/approve");
            let (status, done) = self.as_owner(Method::POST, &path, Value::Null).await;
            assert_eq!(status, 200, "{done}");
            made = done;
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
            for verb in ["approve", "reject", "reveal"] {
                let call = json!({
                    "operation": format!("POST /plans/{{id}}/{verb}"), "path": { "id": plan } });
                podnest.ai.fails(tool, call).await;
            }
        }
        let plans_left = podnest.ai.ok("read", json!({ "operation": "GET /plans" })).await;
        assert_eq!(data(&plans_left)["items"][0]["state"], "waiting");
        assert!(!podnest.is_deleted(&id).await);

        let path = format!("/plans/{plan}/approve");
        assert_eq!(podnest.as_owner(Method::POST, &path, Value::Null).await.0, 200);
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
        for verb in ["approve", "reject", "reveal"] {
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

#[tokio::test]
async fn a_key_that_is_not_for_an_ai_is_refused() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let new = json!({ "team_id": podnest.team.id, "name": "CI", "permissions": ["*"] });
        let (status, made) = podnest.as_owner(Method::POST, "/api-keys", new).await;
        assert_eq!(status, 200, "{made}");
        let key = made["token"].as_str().unwrap();
        let error = Server::connect(&podnest.url, key.into()).await.err().expect("refused");
        assert!(error.to_string().contains("for an AI"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn an_ai_gets_no_other_key_and_no_wider_one() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        let own = format!("/api-keys/{}", podnest.key_id);
        let new = |for_ai: bool| {
            json!({ "team_id": podnest.team.id, "name": "More", "permissions": ["*"],
                    "for_ai": for_ai })
        };
        for (method, path, body) in [
            (Method::POST, "/api-keys", new(false)),
            (Method::POST, "/api-keys", new(true)),
            (Method::PATCH, &own, json!({ "permissions": ["*"] })),
        ] {
            let (status, answer) = podnest.directly(method, path, body).await;
            assert_eq!(status, 409, "{answer}");
        }
        // Not even its owner can turn it into a normal key.
        let normal = json!({ "for_ai": false });
        for (status, answer) in [
            podnest.directly(Method::PATCH, &own, normal.clone()).await,
            podnest.as_owner(Method::PATCH, &own, normal).await,
        ] {
            assert!((400..500).contains(&status), "{status} {answer}");
        }
        for (operation, path) in [
            ("POST /api-keys", json!({})),
            ("PATCH /api-keys/{id}", json!({ "id": podnest.key_id })),
        ] {
            let body = if path == json!({}) { new(false) } else { json!({ "name": "x" }) };
            let call = json!({ "operation": operation, "path": path, "body": body });
            podnest.ai.fails("make_change", call).await;
        }
        let keys = api_keys::Entity::find().all(podnest.cx.db.read()).await.unwrap();
        // The other one belongs to the test team.
        assert_eq!(keys.len(), 2);
        assert!(keys.iter().any(|key| key.id == podnest.key_id && key.for_ai));
        assert_eq!(plans::Entity::find().all(podnest.cx.db.read()).await.unwrap(), []);
    })
    .await;
}

/// Whoever approves sees a new secret on request, and the AI that proposed the change never does.
#[tokio::test]
async fn a_hidden_value_in_a_plan_is_shown_to_the_person_only() {
    both(|db| async move {
        let podnest = Podnest::start(db).await;
        podnest.new_project("Shop").await;
        let environments = podnest.ai.ok("read", json!({ "operation": "GET /environments" })).await;
        let environment = data(&environments)["items"][0]["id"].clone();
        let service = json!({ "operation": "POST /services", "body": {
            "environment_id": environment, "kind": "app", "name": "web",
            "source": { "kind": "image", "repo": "nginx", "root_dir": "", "watch_paths": [] } } });
        let made = podnest.ai.ok("make_change", service).await;
        let service = podnest.id_after_approval(&made).await;
        let variable = json!({
            "operation": "POST /services/{id}/env-vars", "path": { "id": service },
            "body": { "name": "NODE_OPTIONS", "value": "hunter2", "secret": true } });
        let waiting = data(&podnest.ai.ok("make_change", variable).await);
        let plan = waiting["plan_id"].as_str().expect("it waits").to_owned();

        let read = json!({ "operation": "GET /plans/{id}", "path": { "id": plan } });
        let text = podnest.ai.ok("read", read).await;
        assert!(!text.contains("hunter2"), "{text}");
        let path = format!("/plans/{plan}/reveal");
        assert_eq!(podnest.directly(Method::POST, &path, Value::Null).await.0, 403);
        let (status, shown) = podnest.as_owner(Method::POST, &path, Value::Null).await;
        assert_eq!((status, &shown["values"]["value"]), (200, &json!("hunter2")), "{shown}");
    })
    .await;
}
