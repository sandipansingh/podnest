//! A sample Coolify install moves over. Its API is played by a stand-in.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use common::Web;
use podnest_actions::testing::Team;
use podnest_core::new_id;
use podnest_db::{
    entities::{audit_events, crons, databases, members, projects, roles, services, sources},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
    testing::both,
    values,
};
use serde_json::{Map, Value, json};

const SAMPLE: &str = include_str!("../src/routes/imports/coolify/sample.json");
const TOKEN: &str = "1|invented-token";
/// It may read, but not secrets.
const WEAK_TOKEN: &str = "2|invented-weak-token";
/// What Coolify leaves out of every answer for such a token.
const SECRETS: [&str; 6] =
    ["value", "real_value", "dockerfile", "docker_compose_raw", "internal_db_url", "content"];

#[derive(Clone, Default)]
struct Coolify {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
    /// Answers this once, before the real answer.
    first: Arc<Mutex<Option<Response>>>,
}

impl Coolify {
    async fn start() -> Self {
        podnest_integrations::network::allow_this_machine();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let coolify = Self { url, ..Default::default() };
        let router = Router::new().fallback(answer).with_state(coolify.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        coolify
    }

    fn body(&self, team: &Team) -> Value {
        json!({ "team_id": team.id, "url": format!("{}/projects", self.url), "token": TOKEN })
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

async fn answer(State(coolify): State<Coolify>, request: Request) -> Response {
    assert_eq!(request.method(), "GET", "an import changes nothing there");
    coolify.asked.lock().unwrap().push(request.uri().path().to_owned());
    if let Some(first) = coolify.first.lock().unwrap().take() {
        return first;
    }
    let login = request.headers().get("authorization").map(|login| login.to_str().unwrap());
    let weak = login == Some(&format!("Bearer {WEAK_TOKEN}"));
    if !weak && login != Some(&format!("Bearer {TOKEN}")) {
        return (StatusCode::UNAUTHORIZED, "invented-answer").into_response();
    }
    let mut sample: Map<String, Value> = serde_json::from_str(SAMPLE).unwrap();
    let path = request.uri().path().strip_prefix("/api/v1").unwrap_or_default();
    match sample.remove(path) {
        Some(mut found) => {
            if weak {
                hide(&mut found);
            }
            Json(found).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn hide(value: &mut Value) {
    match value {
        Value::Array(all) => all.iter_mut().for_each(hide),
        Value::Object(fields) => {
            fields.retain(|name, _| !SECRETS.contains(&name.as_str()));
            fields.values_mut().for_each(hide);
        }
        _ => {}
    }
}

fn item<'a>(items: &'a Value, environment: &str, name: &str) -> &'a Value {
    let fits = |item: &&Value| item["environment"] == environment && item["name"] == name;
    items.as_array().unwrap().iter().find(fits).unwrap_or_else(|| panic!("no {name}: {items}"))
}

fn noted(item: &Value, text: &str) -> bool {
    item["notes"].as_array().unwrap().iter().any(|note| note.as_str().unwrap().contains(text))
}

#[tokio::test]
async fn a_coolify_install_moves_over_and_can_be_undone() {
    both(|db| async move {
        let coolify = Coolify::start().await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;

        let plan = "POST /imports/coolify?plan=true";
        let shown = web.call(&owner, plan, coolify.body(&team)).await.is(200);
        assert_eq!(projects::Entity::find().count(db.read()).await.unwrap(), 0);
        let warnings = shown["change"]["warnings"].to_string();
        assert!(warnings.contains("2 servers") && warnings.contains("left out: 1"), "{warnings}");
        let shown = &shown["change"]["after"]["items"];

        let body = coolify.body(&team);
        let done = web.call(&owner, "POST /imports/coolify", body).await.is(200);
        let one = format!("GET /imports/{}", done["id"].as_str().unwrap());
        let import = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!((&import["state"], &import["from"]), (&json!("done"), &json!("Coolify")));
        let items = &import["items"];
        assert_eq!(items.as_array().unwrap().len(), shown.as_array().unwrap().len());
        for (item, shown) in items.as_array().unwrap().iter().zip(shown.as_array().unwrap()) {
            for field in ["name", "state", "address", "notes", "env_vars"] {
                assert_eq!(item[field], shown[field], "{item}");
            }
        }

        // One project, with both environments. The empty project is left out.
        assert_eq!(projects::Entity::find().count(db.read()).await.unwrap(), 1);
        let made = item(items, "production", "Web");
        assert_eq!((&made["kind"], &made["state"]), (&json!("app"), &json!("new")));
        let names = ["NIXPACKS_BUILD_CMD", "DATABASE_URL", "REDIS_URL", "API_KEY", "HOST_NAME"];
        for name in names.into_iter().chain(["BASE_URL"]) {
            assert!(made["env_vars"].as_array().unwrap().contains(&name.into()), "{made}");
        }
        for note in
            ["STRIPE_KEY", "sslip.io", "shop.example.com", "uploads", "shop.toml", "Broken times"]
        {
            assert!(noted(made, note), "{note}: {made}");
        }
        for (environment, name, state) in [
            ("production", "Admin", "new"),
            ("production", "Queue screen", "new"),
            ("production", "Shop DB", "new"),
            ("production", "Cache", "new"),
            ("production", "Stock", "new"),
            ("production", "Notes", "left_out"),
            ("staging", "Web", "new"),
        ] {
            assert_eq!(item(items, environment, name)["state"], state, "{name}: {items}");
        }
        for name in ["Search", "Visitor numbers"] {
            let item = item(items, "production", name);
            assert_eq!((&item["kind"], &item["state"]), (&json!("compose"), &json!("new")));
        }
        let stats = item(items, "production", "Visitor numbers");
        assert!(noted(stats, "list of templates") && noted(stats, "stats.example.com"), "{stats}");
        assert!(noted(item(items, "production", "Admin"), "login gate"));
        assert!(noted(item(items, "production", "Stock"), "called root"));
        assert!(noted(item(items, "staging", "Web"), "another environment"));

        let rows = services::Entity::find().all(db.read()).await.unwrap();
        let web_row = rows.iter().find(|row| row.slug == made["address"]).unwrap();
        for (setting, value) in [
            ("port", json!(3000)),
            ("memory_mb", json!(1024)),
            ("cpu_milli", json!(1500)),
            ("health_path", json!("/healthz")),
        ] {
            assert_eq!(web_row.settings.0[setting], value, "{setting}");
        }
        let sources = sources::Entity::find().all(db.read()).await.unwrap();
        let source = sources.iter().find(|source| source.service_id == web_row.id).unwrap();
        assert_eq!(source.repo.as_deref(), Some("corner-shop/web"));
        assert_eq!(source.root_dir, "apps/web");
        let row = rows.iter().find(|row| row.slug == stats["address"]).unwrap();
        assert_eq!(
            row.settings.0["web"][0],
            json!({
                "service": "umami", "port": 3000, "host": null, "path": "/",
            })
        );
        assert_eq!(databases::Entity::find().count(db.read()).await.unwrap(), 3);

        // Each has the time zone of its own server, and none runs before somebody switches it on.
        let mut jobs = crons::Entity::find().all(db.read()).await.unwrap();
        jobs.sort_by(|a, b| a.name.cmp(&b.name));
        let jobs: Vec<_> = jobs
            .iter()
            .map(|job| {
                assert!(!job.enabled && job.next_at.is_none());
                (&*job.name, &*job.schedule, &*job.time_zone, job.part.as_deref(), &*job.command)
            })
            .collect();
        let expected = [
            ("Clean carts", "0 0 * * *", "Asia/Kolkata", None, "node clean.js --key=$API_KEY"),
            ("Tidy visits", "30 2 * * 1", "Europe/Berlin", Some("umami"), "node tidy.js"),
        ];
        assert_eq!(jobs, expected);
        assert_eq!(made["scheduled_jobs"][0]["name"], "Clean carts");

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let list = web.call(&owner, "GET /projects", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn no_answer_and_no_record_holds_a_secret() {
    both(|db| async move {
        let coolify = Coolify::start().await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let line = "POST /imports/coolify?plan=true";
        let shown = web.call(&owner, line, coolify.body(&team)).await;
        let done = web.call(&owner, "POST /imports/coolify", coolify.body(&team)).await;
        let line = format!("GET /imports/{}", done.json()["id"].as_str().unwrap());
        let read = web.call(&owner, &line, Value::Null).await;
        let mut wrong = coolify.body(&team);
        wrong["token"] = "3|invented-wrong".into();
        let refused = web.call(&owner, "POST /imports/coolify", wrong).await;
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        for text in [shown.text, done.text, read.text, refused.text, format!("{events:?}")] {
            // Every secret of the sample has this word in it.
            assert!(!text.contains("invented"), "{text}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_command_is_only_for_who_may_read_the_job_itself() {
    both(|db| async move {
        let coolify = Coolify::start().await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let done = web.call(&owner, "POST /imports/coolify", coolify.body(&team)).await.is(200);
        let line = format!("GET /imports/{}", done["id"].as_str().unwrap());
        let member = web.session(&team.member).await;
        for (permissions, sees) in
            [(json!(["projects.read"]), false), (json!(["projects.read", "services.read"]), true)]
        {
            let tx = db.begin_write().await.unwrap();
            let role = new_id("role");
            roles::Entity::insert(roles::ActiveModel {
                id: Set(role.clone()),
                team_id: Set(Some(team.id.clone())),
                name: Set(role.clone()),
                permissions: Set(values::Json(permissions)),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            members::Entity::update_many()
                .set(members::ActiveModel { role_id: Set(role), ..Default::default() })
                .filter(members::Column::UserId.eq(&team.member.id))
                .exec(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let read = web.call(&member, &line, Value::Null).await;
            assert_eq!(read.text.contains("clean.js"), sees, "{}", read.text);
            let items = &read.is(200)["items"];
            let made = item(items, "production", "Web");
            assert_eq!(noted(made, "may not see its scheduled jobs: 1"), !sees, "{made}");
        }
    })
    .await;
}

#[tokio::test]
async fn it_says_what_is_wrong() {
    both(|db| async move {
        let coolify = Coolify::start().await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        for (field, value, expected) in [
            ("token", json!("3|other"), "refused"),
            ("token", json!(""), "refused"),
            ("token", json!("line\nbreak"), "refused"),
            ("token", json!(WEAK_TOKEN), "read:sensitive"),
            ("url", json!("coolify.example.com"), "address"),
            ("url", json!("ftp://coolify.example.com"), "address"),
            ("url", json!("http://user:pass@coolify.example.com"), "address"),
            ("url", json!("http://127.0.0.1:1"), "reached"),
            ("url", json!("http://169.254.169.254"), "never connects"),
            ("projects", json!(["Other"]), "Other"),
        ] {
            let mut body = coolify.body(&team);
            body[field] = value;
            let answer = web.call(&owner, "POST /imports/coolify", body).await.is(400);
            assert_eq!(answer["error"]["field"], field, "{answer}");
            assert!(answer["error"]["message"].as_str().unwrap().contains(expected), "{answer}");
        }
        assert_eq!(projects::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn it_waits_when_coolify_wants_fewer_requests_and_follows_no_redirect() {
    both(|db| async move {
        let coolify = Coolify::start().await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let line = "POST /imports/coolify?plan=true";
        let slower = (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")]).into_response();
        *coolify.first.lock().unwrap() = Some(slower);
        web.call(&owner, line, coolify.body(&team)).await.is(200);

        let away = (StatusCode::FOUND, [("location", "/api/v1/projects")]).into_response();
        *coolify.first.lock().unwrap() = Some(away);
        let before = coolify.asked();
        let text = web.call(&owner, line, coolify.body(&team)).await.fails(400, "invalid");
        assert!(text.contains("another address"), "{text}");
        assert_eq!(coolify.asked(), before + 1);
    })
    .await;
}

#[tokio::test]
async fn only_chosen_projects_come_over() {
    both(|db| async move {
        let coolify = Coolify::start().await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let line = "POST /imports/coolify?plan=true";
        for (chosen, status) in [("Corner Shop", 200), ("prj-shop", 200), ("prj-empty", 400)] {
            let mut body = coolify.body(&team);
            body["projects"] = json!([chosen]);
            web.call(&owner, line, body).await.is(status);
        }
    })
    .await;
}

#[tokio::test]
async fn nobody_else_can_make_podnest_connect() {
    both(|db| async move {
        let coolify = Coolify::start().await;
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.admin).await;
        let line = "POST /imports/coolify";
        web.call(&stranger, line, coolify.body(&team)).await.fails(404, "not_found");
        web.call("", line, coolify.body(&team)).await.fails(401, "signed_out");
        assert_eq!(coolify.asked(), 0);

        // Only the first team reaches private networks.
        let mut inside = coolify.body(&other);
        inside["url"] = "http://10.0.0.5".into();
        let text = web.call(&stranger, line, inside).await.fails(400, "invalid");
        assert!(text.contains("private network"), "{text}");
    })
    .await;
}

/// Answers each path with a body, or never answers.
async fn answers(paths: Option<Value>) -> String {
    podnest_integrations::network::allow_this_machine();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(move |request: Request| {
        let paths = paths.clone();
        async move {
            let Some(paths) = paths else { return std::future::pending().await };
            match paths.get(request.uri().path().trim_start_matches("/api/v1/")) {
                Some(found) => Json(found.clone()).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// An install with one app and one database.
fn small(git_repository: &str, database: Value) -> Value {
    let project = json!({
        "uuid": "p", "name": "Shop", "environments": [{ "id": 1, "name": "production" }],
    });
    let app = json!({
        "uuid": "a", "name": "Web", "environment_id": 1, "dockerfile": null,
        "build_pack": "railpack", "ports_exposes": "3000", "git_repository": git_repository,
    });
    json!({
        "projects": [project], "projects/p": project, "applications": [app], "applications/a": app,
        "applications/a/envs": [{ "key": "DB_PASSWORD", "value": "abc$SuperS3cretTail" }],
        "databases": [database], "databases/d/envs": [], "services": [],
    })
}

#[tokio::test]
async fn no_part_of_a_secret_is_shown_or_recorded() {
    both(|db| async move {
        let database = json!({
            "uuid": "d", "name": "DB", "environment_id": 1, "internal_db_url": "",
            "database_type": "standalone-postgresql", "postgres_password": "abcS3cret",
        });
        let address = "https://git.example.com/o/shop.git?private_token=glpat-S3cret";
        let url = answers(Some(small(address, database))).await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let body = json!({ "team_id": team.id, "url": url, "token": "t" });
        let shown = web.call(&owner, "POST /imports/coolify?plan=true", body.clone()).await;
        let done = web.call(&owner, "POST /imports/coolify", body).await.is(200);
        let line = format!("GET /imports/{}", done["id"].as_str().unwrap());
        let read = web.call(&owner, &line, Value::Null).await;
        let events = format!("{:?}", audit_events::Entity::find().all(db.read()).await.unwrap());
        for text in [&shown.text, &read.text, &events] {
            assert!(text.contains("DB_PASSWORD") && !text.contains("S3cret"), "{text}");
        }
    })
    .await;
}

#[tokio::test]
async fn one_odd_database_does_not_stop_the_rest() {
    both(|db| async move {
        let database = json!({
            "uuid": "d", "name": "DB", "environment_id": 1, "internal_db_url": "",
            "database_type": "standalone-postgresql", "postgres_user": "a b;'\"",
            "postgres_db": "-x y", "postgres_password": "new\nline '\"$(id)",
            "image": "evil image:$(id)",
        });
        let url = answers(Some(small("o/shop", database))).await;
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let body = json!({ "team_id": team.id, "url": url, "token": "t" });
        let shown = web.call(&owner, "POST /imports/coolify?plan=true", body).await.is(200);
        let items = &shown["change"]["after"]["items"];
        assert_eq!(item(items, "production", "Web")["state"], "new");
        assert_eq!(item(items, "production", "DB")["state"], "left_out");
    })
    .await;
}

#[tokio::test]
async fn one_team_does_not_hold_everybody_up() {
    both(|db| async move {
        let (slow, coolify) = (answers(None).await, Coolify::start().await);
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.admin).await;
        let line = "POST /imports/coolify?plan=true";
        let body = json!({ "team_id": other.id, "url": slow, "token": "t" });
        // It holds its place while nobody looks after it.
        let mut first = Box::pin(web.call(&stranger, line, body.clone()));
        let answer = tokio::time::timeout(Duration::from_millis(500), &mut first).await;
        assert!(answer.is_err());
        for _ in 0..4 {
            let text = web.call(&stranger, line, body.clone()).await.fails(409, "conflict");
            assert!(text.contains("already reading"), "{text}");
        }
        let owner = web.session(&team.owner).await;
        let answer = web.call(&owner, line, coolify.body(&team));
        tokio::time::timeout(Duration::from_secs(10), answer).await.unwrap().is(200);

        // Whoever hangs up makes room again.
        drop(first);
        let mut again = body;
        again["url"] = answers(Some(json!({}))).await.into();
        web.call(&stranger, line, again).await.is(400);
    })
    .await;
}
