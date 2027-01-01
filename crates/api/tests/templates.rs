//! The list of one-click services.

mod common;

use common::Web;
use podnest_actions::{areas::templates::template_id, testing::Team};
use podnest_api::{EngineClient, app};
use podnest_core::Config;
use podnest_db::{
    Db,
    entities::{deploys, jobs, services, templates, usage_samples},
    kinds::{DeployState, JobState},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::{Value, json};

const COMPOSE: &str = "services:\n  app:\n    image: app:1.2\n    environment: [KEY]\n";

async fn add(db: &Db, slug: &str, name: &str, category: &str) {
    add_with(db, slug, name, category, Value::Null).await;
}

/// `uses_mb` is what its start test measured.
async fn add_with(db: &Db, slug: &str, name: &str, category: &str, uses_mb: Value) {
    let definition = json!({
        "slug": slug, "name": name, "version": "1.2", "category": category,
        "description": format!("{name} is useful."), "tags": ["self-hosted"],
        "docs": "https://example.com", "needs": ["ports"],
        "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
        "variables": [
            { "name": "HOST", "make": "domain" },
            { "name": "KEY", "make": "password" },
            { "name": "MAIL", "make": "input", "required": true },
            { "name": "SMTP_PASSWORD", "make": "input" },
            { "name": "ZONE", "make": "input", "value": "UTC" },
        ],
        "web": [{ "service": "app", "port": 80, "domain": "HOST" }],
        "compose": COMPOSE, "uses_mb": uses_mb,
    });
    let tx = db.begin_write().await.unwrap();
    templates::Entity::insert(templates::ActiveModel {
        id: Set(template_id(slug)),
        slug: Set(slug.to_owned()),
        name: Set(name.to_owned()),
        version: Set("1.2".to_owned()),
        source: Set("https://example.com/p".to_owned()),
        license: Set("MIT".to_owned()),
        definition: Set(definition.to_string()),
        checked_at: Set(Some(5)),
        check_result: Set(Some("ok".to_owned())),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn slugs(page: &Value) -> Vec<&str> {
    page["items"].as_array().unwrap().iter().map(|item| item["slug"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn templates_are_listed_and_searched() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        add(&db, "ghost", "Ghost", "cms").await;
        add(&db, "actual", "Actual Budget", "finance").await;
        add(&db, "wordpress", "WordPress", "cms").await;
        let member = web.session(&team.member).await;
        let get = async |line: &str| web.call(&member, line, Value::Null).await;

        let all = get("GET /templates").await.is(200);
        assert_eq!(slugs(&all), ["actual", "ghost", "wordpress"]);
        let one = &all["items"][0];
        assert_eq!((&one["category"], &one["version"]), (&json!("finance"), &json!("1.2")));
        assert_eq!(one["needs"], json!(["ports"]));

        assert_eq!(slugs(&get("GET /templates?q=PRESS").await.is(200)), ["wordpress"]);
        assert_eq!(slugs(&get("GET /templates?q=budget%20actual").await.is(200)), ["actual"]);
        assert_eq!(
            slugs(&get("GET /templates?category=cms").await.is(200)),
            ["ghost", "wordpress"]
        );
        let first = get("GET /templates?category=cms&limit=1").await.is(200);
        assert_eq!(slugs(&first), ["ghost"]);
        let next = first["next"].as_str().unwrap();
        let line = format!("GET /templates?category=cms&limit=1&after={next}");
        assert_eq!(slugs(&get(&line).await.is(200)), ["wordpress"]);

        web.call("", "GET /templates", Value::Null).await.is(401);
    })
    .await;
}

#[tokio::test]
async fn a_template_says_what_it_asks_for() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        add(&db, "ghost", "Ghost", "cms").await;
        let member = web.session(&team.member).await;
        let one = web.call(&member, "GET /templates/ghost", Value::Null).await.is(200);
        assert_eq!(one["license"], "MIT");
        assert_eq!(one["compose"], COMPOSE);
        assert_eq!(one["keeps_data"], false);
        assert_eq!(
            one["variables"],
            json!([
                { "name": "MAIL", "default": null, "required": true, "secret": false },
                { "name": "SMTP_PASSWORD", "default": null, "required": false, "secret": true },
                { "name": "ZONE", "default": "UTC", "required": false, "secret": false },
            ])
        );
        web.call(&member, "GET /templates/nothing", Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_template_is_installed_and_updated() {
    both(|db| async move {
        let (mut web, team) = Web::with_team(db.clone()).await;
        add(&db, "ghost", "Ghost", "cms").await;
        let admin = web.session(&team.admin).await;
        let project = web.new_project(&admin, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let all = web.call(&admin, &line, Value::Null).await.is(200);
        let environment = all["items"][0]["id"].as_str().unwrap().to_owned();
        let install = "POST /templates/ghost/install";
        let new = json!({ "environment_id": environment, "name": "Blog" });

        let with_domain = web.router.clone();
        let config = Config { apps_domain: None, ..common::config(web.folder.path()) };
        let engine = EngineClient::new(&config.engine_socket);
        web.router = app(web.cx.clone(), engine, &config).0;
        let answer = web.call(&admin, install, new.clone()).await;
        assert!(answer.fails(409, "conflict").contains("no domain for its apps"));
        web.router = with_domain;

        let answer = web.call(&admin, install, new.clone()).await;
        assert_eq!(answer.fails(400, "invalid"), "Please fill in: MAIL.");
        let mut new = new;
        new["variables"] = json!({ "MAIL": "me@example.com" });
        let mut private = new.clone();
        private["registries"] = json!(["con_none"]);
        web.call(&admin, install, private).await.fails(404, "not_found");
        let plan = web.call(&admin, &format!("{install}?plan=true"), new.clone()).await.is(200);
        assert!(plan.to_string().contains("blog.apps.example.com"), "{plan}");

        let done = web.call(&admin, install, new).await.is(200);
        assert_eq!(done["made"]["KEY"].as_str().unwrap().len(), 32);
        assert_eq!(done["made"].as_object().unwrap().len(), 1);
        let id = done["id"].as_str().unwrap();
        // It is shown only that once.
        for line in [format!("GET /services/{id}"), format!("GET /services/{id}/env-vars")] {
            let text = web.call(&admin, &line, Value::Null).await.is(200).to_string();
            assert!(!text.contains(done["made"]["KEY"].as_str().unwrap()), "{text}");
        }
        let update = format!("POST /services/{id}/update");
        let busy = web.call(&admin, &update, Value::Null).await.fails(409, "conflict");
        assert_eq!(busy, "It is still being installed or updated.");
        let line = format!("PATCH /services/{id}");
        web.call(&admin, &line, json!({ "settings": {} })).await.fails(400, "invalid");
        web.call(&admin, &line, json!({ "name": "News" })).await.is(200);
        let service = web.call(&admin, &format!("GET /services/{id}"), Value::Null).await.is(200);
        assert_eq!((&service["name"], &service["version"]), (&json!("News"), &json!("1.2")));
        assert_eq!(service["url"], "https://blog.apps.example.com");
        assert_eq!(service["settings"]["template"], "ghost");
        assert_eq!(service["settings"]["total_memory_mb"], 1024);
        let line = format!("PUT /services/{id}/registries");
        let wrong = json!({ "registries": ["con_none"] });
        web.call(&admin, &line, wrong.clone()).await.fails(404, "not_found");
        web.call(&admin, &line, json!({ "registries": [] })).await.fails(409, "conflict");
        let line = format!("PUT /services/{id}/memory");
        web.call(&admin, &line, json!({ "memory_mb": 4096 })).await.fails(409, "conflict");
        // Strangers get the same answer as for one that does not exist, whatever kind it is.
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let git = json!({ "kind": "git", "repo": "https://example.com/a.git" });
        let app = json!({ "environment_id": environment, "kind": "app", "name": "App",
            "source": git });
        let app = web.call(&admin, "POST /services", app).await.is(200);
        for (method, end) in [
            ("PATCH", ""),
            ("DELETE", ""),
            ("POST", "/update"),
            ("PUT", "/registries"),
            ("PUT", "/memory"),
        ] {
            let mut answers = Vec::new();
            for id in [id, app["id"].as_str().unwrap(), "svc_none"] {
                let line = format!("{method} /services/{id}{end}");
                let answer =
                    web.call(&stranger, &line, json!({ "name": "Mine", "registries": [] })).await;
                answers.push((answer.status, answer.text));
            }
            assert_eq!(answers[0].0, 404);
            assert!(answers.iter().all(|one| *one == answers[2]), "{method} {end}: {answers:?}");
        }
        web.call(&admin, &format!("DELETE /services/{id}"), Value::Null).await.is(200);
        web.call(&admin, &update, Value::Null).await.fails(404, "not_found");
        let member = web.session(&team.member).await;
        web.call(&member, "POST /services/svc_none/update", Value::Null)
            .await
            .fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn an_install_warns_if_the_server_has_too_little_memory() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        add_with(&db, "small", "Small", "cms", json!(1)).await;
        add_with(&db, "huge", "Huge", "cms", json!(900_000_000)).await;
        add(&db, "unknown", "Unknown", "cms").await;
        let admin = web.session(&team.admin).await;
        let get = async |line: &str| web.call(&admin, line, Value::Null).await;
        assert_eq!(get("GET /templates/small").await.is(200)["uses_mb"], 1);
        assert_eq!(get("GET /templates/unknown").await.is(200)["uses_mb"], Value::Null);

        // Podnest's own server is asked directly, also without monitoring.
        let answer = |uses_mb: Value, too_little: Value| {
            json!({ "uses_mb": uses_mb, "too_little": too_little })
        };
        for (slug, expected) in [
            ("small", answer(json!(1), json!(false))),
            ("huge", answer(json!(900_000_000), json!(true))),
            ("unknown", answer(Value::Null, Value::Null)),
        ] {
            assert_eq!(get(&format!("GET /templates/{slug}/memory")).await.is(200), expected);
        }
        get("GET /templates/nothing/memory").await.fails(404, "not_found");

        let project = web.new_project(&admin, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environment = get(&line).await.is(200)["items"][0]["id"].clone();
        let new = json!({ "environment_id": environment, "name": "Blog",
            "variables": { "MAIL": "me@example.com" } });
        for (slug, warns) in [("small", false), ("huge", true), ("unknown", false)] {
            let line = format!("POST /templates/{slug}/install?plan=true");
            let plan = web.call(&admin, &line, new.clone()).await.is(200);
            let warnings = plan["change"]["warnings"].to_string();
            assert_eq!(warnings.contains("MB of memory"), warns, "{slug}: {warnings}");
        }
        // It is only a warning.
        web.call(&admin, "POST /templates/huge/install", new).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn the_memory_of_another_server_comes_from_monitoring() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        add_with(&db, "ghost", "Ghost", "cms", json!(500)).await;
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id, "name": "Second", "host": "203.0.113.7" });
        let server = web.call(&owner, "POST /servers", new).await.is(200)["id"].clone();
        let server = server.as_str().unwrap();
        let line = format!("GET /templates/ghost/memory?server_id={server}");
        let too_little =
            async || web.call(&owner, &line, Value::Null).await.is(200)["too_little"].clone();
        assert_eq!(too_little().await, Value::Null);

        let now = web.cx.clock.now_ms();
        let measured = async |id: &str, at: i64, free_mb: i64| {
            let total = 2000 * 1024 * 1024;
            let sample = usage_samples::ActiveModel {
                id: Set(id.to_owned()),
                server_id: Set(Some(server.to_owned())),
                service_id: Set(None),
                at: Set(at),
                cpu_milli: Set(0),
                memory_bytes: Set(total - free_mb * 1024 * 1024),
                disk_bytes: Set(0),
                net_in: Set(0),
                net_out: Set(0),
                cpu_total_milli: Set(None),
                memory_total_bytes: Set(Some(total)),
                disk_total_bytes: Set(None),
                swap_bytes: Set(None),
                swap_total_bytes: Set(None),
            };
            let insert = usage_samples::Entity::insert(sample);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        };
        // An hour ago says nothing about now.
        measured("use_1", now - 60 * 60 * 1000, 100).await;
        assert_eq!(too_little().await, Value::Null);
        measured("use_2", now, 499).await;
        assert_eq!(too_little().await, true);
        measured("use_3", now, 500).await;
        assert_eq!(too_little().await, false);

        // Another team does not learn that this server exists.
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn an_update_counts_the_memory_that_the_old_version_gives_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        add_with(&db, "ghost", "Ghost", "cms", json!(500)).await;
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id, "name": "Second", "host": "203.0.113.7" });
        let server = web.call(&owner, "POST /servers", new).await.is(200)["id"].clone();
        let server = server.as_str().unwrap();
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let all = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({ "environment_id": all["items"][0]["id"], "name": "Blog",
            "variables": { "MAIL": "me@example.com" } });
        let done = web.call(&owner, "POST /templates/ghost/install", new).await.is(200);
        let id = done["id"].as_str().unwrap();

        // It runs on the second server, and its template has a newer version.
        let deploy = deploys::Entity::find().one(db.read()).await.unwrap().unwrap();
        let job = jobs::Entity::find().one(db.read()).await.unwrap().unwrap();
        let service = services::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap();
        let template = templates::Entity::find().one(db.read()).await.unwrap().unwrap();
        let definition = template.definition.replace(r#""version":"1.2""#, r#""version":"1.3""#);
        let tx = db.begin_write().await.unwrap();
        let mut service = service.into_active_model();
        service.server_id = Set(server.to_owned());
        service.live_deploy_id = Set(Some(deploy.id.clone()));
        service.version = Set(Some("1.2".to_owned()));
        service.update(&*tx).await.unwrap();
        let mut deploy = deploy.into_active_model();
        deploy.state = Set(DeployState::Ready);
        deploy.update(&*tx).await.unwrap();
        let mut job = job.into_active_model();
        job.state = Set(JobState::Done);
        job.update(&*tx).await.unwrap();
        let mut template = template.into_active_model();
        template.version = Set("1.3".to_owned());
        template.definition = Set(definition);
        template.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let line = format!("POST /services/{id}/update?plan=true");
        let plan = async || web.call(&owner, &line, Value::Null).await.is(200)["change"].clone();
        let measured = async |row: &str, of_server: bool, memory_mb: i64| {
            let sample = usage_samples::ActiveModel {
                id: Set(row.to_owned()),
                server_id: Set(of_server.then(|| server.to_owned())),
                service_id: Set((!of_server).then(|| id.to_owned())),
                at: Set(web.cx.clock.now_ms()),
                cpu_milli: Set(0),
                memory_bytes: Set(memory_mb * 1024 * 1024),
                disk_bytes: Set(0),
                net_in: Set(0),
                net_out: Set(0),
                cpu_total_milli: Set(None),
                memory_total_bytes: Set(of_server.then_some(2000 * 1024 * 1024)),
                disk_total_bytes: Set(None),
                swap_bytes: Set(None),
                swap_total_bytes: Set(None),
            };
            let insert = usage_samples::Entity::insert(sample);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        };
        // 100 MB are free, but nobody knows yet what the old version gives back.
        measured("use_1", true, 1900).await;
        assert_eq!(plan().await["after"]["too_little_memory"], false);
        measured("use_2", false, 399).await;
        let short = plan().await;
        assert_eq!(short["after"]["too_little_memory"], true, "{short}");
        assert!(short["warnings"].to_string().contains("500 MB of memory"), "{short}");
        measured("use_3", false, 400).await;
        assert_eq!(plan().await["after"]["too_little_memory"], false);
    })
    .await;
}

#[tokio::test]
async fn an_install_brings_a_backup_plan() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let admin = web.session(&team.admin).await;
        let call = async |line: &str, body: Value| web.call(&admin, line, body).await;
        let content = json!({
            "name": "Our app",
            "compose": "services: { app: { image: 'app:1', volumes: ['data:/data'] } }\nvolumes: { data: {} }\n",
        });
        let new = json!({ "team_id": team.id, "content": content });
        let template = call("POST /team-templates", new).await.is(200)["id"].clone();
        let template = template.as_str().unwrap();
        let one = call(&format!("GET /templates/{template}"), Value::Null).await.is(200);
        assert_eq!(one["keeps_data"], true);

        let place = json!({ "team_id": team.id, "kind": "webdav", "name": "NAS",
            "settings": { "url": "https://nas.example.com/b" } });
        let store = call("POST /backup-stores", place).await.is(200)["id"].clone();
        let project = web.new_project(&admin, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environment = call(&line, Value::Null).await.is(200)["items"][0]["id"].clone();
        let install = format!("POST /templates/{template}/install");
        let plain = json!({ "environment_id": environment, "name": "Plain" });
        let plan = call(&format!("{install}?plan=true"), plain.clone()).await.is(200);
        assert!(plan["change"]["warnings"].to_string().contains("no backups"), "{plan}");
        call(&install, plain).await.is(200);
        assert_eq!(call("GET /backup-plans", Value::Null).await.is(200)["items"], json!([]));

        let new = json!({ "environment_id": environment, "name": "Safe",
            "backups": { "store_id": store, "time_zone": "Asia/Kolkata", "keep_days": 30 } });
        let id = call(&install, new).await.is(200)["id"].clone();
        let plans = call("GET /backup-plans", Value::Null).await.is(200);
        let [plan] = &**plans["items"].as_array().unwrap() else { panic!("{plans}") };
        assert_eq!((&plan["service_id"], &plan["store_id"]), (&id, &store));
        assert_eq!((&plan["schedule"], &plan["enabled"]), (&json!("0 3 * * *"), &json!(true)));
        assert_eq!((&plan["keep_count"], &plan["keep_days"]), (&Value::Null, &json!(30)));
        assert!(plan["next_run_at"].is_i64());
    })
    .await;
}

#[tokio::test]
async fn a_team_keeps_templates_of_its_own() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let admin = web.session(&team.admin).await;
        let member = web.session(&team.member).await;
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let content = json!({
            "name": "Our app",
            "compose": "services:\n  app:\n    image: app:1\n    ports: ['80']\n    environment: { MAIL: '${MAIL}', LICENSE_KEY: '${LICENSE_KEY}' }\n",
            "variables": [
                { "name": "MAIL", "from": "person", "required": true },
                { "name": "LICENSE_KEY", "from": "person" },
            ],
        });
        let new = json!({ "team_id": team.id, "content": content });
        web.call(&member, "POST /team-templates", new.clone()).await.fails(403, "forbidden");
        web.call(&stranger, "POST /team-templates", new.clone()).await.fails(404, "not_found");
        let mut wrong = new.clone();
        wrong["content"]["compose"] =
            json!("services: { app: { image: a, environment: { DB_PASSWORD: hunter2 } } }");
        let message = web.call(&admin, "POST /team-templates", wrong).await.fails(400, "invalid");
        assert!(message.contains("DB_PASSWORD") && !message.contains("hunter2"), "{message}");
        let made = web.call(&admin, "POST /team-templates", new).await.is(200);
        let id = made["id"].as_str().unwrap();

        let all = web.call(&member, "GET /team-templates", Value::Null).await.is(200);
        assert_eq!((&all["items"][0]["name"], &all["items"][0]["version"]), (&json!("Our app"), &json!("1")));
        let all = web.call(&stranger, "GET /team-templates", Value::Null).await.is(200);
        assert_eq!(all["items"], json!([]));
        // It is not in the list that everyone sees.
        let list = web.call(&member, "GET /templates", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        let one = format!("GET /team-templates/{id}");
        let read = web.call(&member, &one, Value::Null).await.is(200);
        assert_eq!(read["content"]["web"][0]["service"], "app");
        let shown = web.call(&member, &format!("GET /templates/{id}"), Value::Null).await.is(200);
        assert_eq!((&shown["team_id"], &shown["source"]), (&json!(team.id), &json!("")));
        assert_eq!(shown["variables"][1]["secret"], true);

        // What a stranger hears is the same as for one that does not exist.
        for (line, body) in [
            ("GET /team-templates/ID", Value::Null),
            ("GET /templates/ID", Value::Null),
            ("PUT /team-templates/ID", content.clone()),
            ("DELETE /team-templates/ID", Value::Null),
        ] {
            let real = web.call(&stranger, &line.replace("ID", id), body.clone()).await;
            let none = web.call(&stranger, &line.replace("ID", "otpl_none"), body).await;
            assert_eq!((real.status, &real.text), (none.status, &none.text), "{line}");
            assert_eq!(real.status, 404);
        }

        let project = web.new_project(&admin, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let place = web.call(&admin, &line, Value::Null).await.is(200);
        let install = json!({
            "environment_id": place["items"][0]["id"], "name": "One",
            "variables": { "MAIL": "me@example.com" },
        });
        let line = format!("POST /templates/{id}/install");
        web.call(&member, &line, install.clone()).await.fails(403, "forbidden");
        let service = web.call(&admin, &line, install).await.is(200);
        let line = format!("GET /services/{}", service["id"].as_str().unwrap());
        let service = web.call(&member, &line, Value::Null).await.is(200);
        assert_eq!(service["settings"]["template"], id);
        assert_eq!(service["url"], "https://one.apps.example.com");

        let mut next = content;
        next["name"] = json!("Our new app");
        let line = format!("PUT /team-templates/{id}");
        web.call(&member, &line, next.clone()).await.fails(403, "forbidden");
        web.call(&admin, &line, next).await.is(200);
        assert_eq!(web.call(&member, &one, Value::Null).await.is(200)["version"], "2");
        web.call(&admin, &format!("DELETE /team-templates/{id}"), Value::Null).await.is(200);
        web.call(&admin, &one, Value::Null).await.fails(404, "not_found");
    })
    .await;
}
