//! Apps that nobody visits, and apps with too high a limit.

mod common;

use common::Web;
use podnest_actions::{areas::request_logs, testing::Team};
use podnest_core::created_at_ms;
use podnest_db::{
    entities::{deploys, services, settings, usage_samples, visitor_counts},
    kinds::{DeployState, DeployTrigger},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

const DAY: i64 = 24 * 60 * 60 * 1000;
const MB: i64 = 1024 * 1024;

/// An app that is live since `days` days.
async fn app(
    web: &Web,
    cookie: &str,
    team: &Team,
    name: &str,
    memory_mb: u64,
    days: i64,
) -> String {
    let project = web.new_project(cookie, team, name).await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(cookie, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app",
        "name": name,
        "source": { "kind": "github", "repo": "someone/app" },
        "settings": { "memory_mb": memory_mb },
    });
    let app = web.call(cookie, "POST /services", new).await.is(200);
    let id = app["id"].as_str().unwrap().to_owned();
    let deploy = deploys::ActiveModel {
        id: Set(format!("dep_{name}")),
        service_id: Set(id.clone()),
        number: Set(1),
        state: Set(DeployState::Ready),
        url_id: Set(name.to_lowercase()),
        settings: Set(Json(json!({}))),
        trigger: Set(DeployTrigger::Manual),
        tries: Set(1),
        live_at: Set(Some(web.cx.clock.now_ms() - days * DAY)),
        ..Default::default()
    };
    let tx = web.cx.db.begin_write().await.unwrap();
    deploy.insert(&*tx).await.unwrap();
    let row = services::Entity::find_by_id(&id).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.live_deploy_id = Set(Some(format!("dep_{name}")));
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    id
}

/// One sample every two minutes.
async fn used(web: &Web, id: &str, days: i64, most_mb: i64) {
    let now = web.cx.clock.now_ms();
    let samples = (0..days * 720).map(|at| usage_samples::ActiveModel {
        id: Set(format!("use_{id}_{at}")),
        server_id: Set(None),
        service_id: Set(Some(id.to_owned())),
        at: Set(now - at * 120_000),
        cpu_milli: Set(1),
        memory_bytes: Set(if at == 5 { most_mb * MB } else { 40 * MB }),
        disk_bytes: Set(0),
        net_in: Set(0),
        net_out: Set(0),
        ..Default::default()
    });
    for part in samples.collect::<Vec<_>>().chunks(1000) {
        let insert = usage_samples::Entity::insert_many(part.to_vec());
        insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
    }
}

async fn counted(web: &Web, id: &str, days: i64, views: i64) {
    let now = web.cx.clock.now_ms();
    let at = ulid_at(now - days * DAY, id);
    assert_eq!(created_at_ms(&format!("set_{at}")), Some(now - days * DAY));
    let row = settings::ActiveModel {
        id: Set(format!("set_{at}")),
        key: Set(request_logs::key(id)),
        value: Set(Some(Json(json!(true)))),
        ..Default::default()
    };
    let tx = web.cx.db.begin_write().await.unwrap();
    settings::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    for (kind, count) in [("views", views), ("requests", 70)] {
        let count = visitor_counts::ActiveModel {
            service_id: Set(id.to_owned()),
            day: Set(now / DAY - 3),
            kind: Set(kind.to_owned()),
            name: Set(String::new()),
            count: Set(count),
        };
        let insert = visitor_counts::Entity::insert(count);
        insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
    }
}

/// IDs begin with their time, and `new_id` always takes the real one.
fn ulid_at(at_ms: i64, service_id: &str) -> String {
    const LETTERS: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let time = (0..10).rev().map(|at| LETTERS[(at_ms >> (at * 5)) as usize & 31] as char);
    time.chain(service_id[service_id.len() - 16..].chars()).collect()
}

#[tokio::test]
async fn names_what_nobody_visits_and_what_has_too_much() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        // Too much memory, but it has visitors.
        let big = app(&web, &owner, &team, "Big", 2048, 60).await;
        used(&web, &big, 10, 300).await;
        counted(&web, &big, 40, 5).await;
        // Nobody comes, and its limit fits.
        let old = app(&web, &owner, &team, "Old", 128, 60).await;
        used(&web, &old, 10, 60).await;
        counted(&web, &old, 20, 0).await;
        // All of these say too little to judge.
        let fresh = app(&web, &owner, &team, "Fresh", 2048, 2).await;
        used(&web, &fresh, 2, 50).await;
        counted(&web, &fresh, 40, 0).await;
        let unknown = app(&web, &owner, &team, "Unknown", 2048, 60).await;
        counted(&web, &unknown, 3, 0).await;
        app(&web, &owner, &team, "Silent", 2048, 60).await;

        let found = web.call(&owner, "GET /room-to-save", Value::Null).await.is(200);
        let (running, measured, counted) =
            (&found["running"], &found["measured"], &found["counted"]);
        assert_eq!((running, measured, counted), (&json!(5), &json!(2), &json!(3)));
        let apps = found["apps"].as_array().unwrap();
        assert_eq!(apps.len(), 2, "{apps:?}");
        assert_eq!(apps[0]["name"], "Old");
        assert_eq!(apps[0]["unvisited"]["days"], 20);
        assert_eq!(apps[0]["unvisited"]["requests"], 70);
        assert!(apps[0]["unvisited"]["memory_bytes"].as_i64().unwrap() >= 40 * MB);
        assert_eq!(apps[0]["memory"], Value::Null);
        assert_eq!(apps[1]["name"], "Big");
        assert_eq!(apps[1]["unvisited"], Value::Null);
        let memory = json!({ "limit_mb": 2048, "most_mb": 300, "enough_mb": 512, "days": 10 });
        assert_eq!(apps[1]["memory"], memory);

        let theirs = web.call(&stranger, "GET /room-to-save", Value::Null).await.is(200);
        assert_eq!(theirs, json!({ "apps": [], "running": 0, "measured": 0, "counted": 0 }));
    })
    .await;
}
