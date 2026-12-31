mod common;

use common::Web;
use podnest_actions::{Registry, Risk, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{alerts, environments, jobs, members, notification_targets, servers, services},
    kinds::{AlertState, JobState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr,
    },
    testing::both,
};
use serde_json::{Value, json};

const URL: &str = "https://hooks.example.com/hunter2";

fn new(team: &Team) -> Value {
    json!({
        "team_id": team.id,
        "provider": "webhook",
        "name": "Ops",
        "settings": { "url": URL, "signing_secret": "s3cret" },
        "events": ["site.*", "disk.full"],
    })
}

/// A team, its owner's session and a saved target.
async fn start(db: Db) -> (Web, Team, String, String) {
    let (web, team) = Web::with_team(db).await;
    let owner = web.session(&team.owner).await;
    let done = web.call(&owner, "POST /notification-targets", new(&team)).await.is(200);
    let one = format!("/notification-targets/{}", done["id"].as_str().unwrap());
    (web, team, owner, one)
}

async fn settings(web: &Web, one: &str) -> Value {
    let id = one.rsplit('/').next().unwrap();
    let row = notification_targets::Entity::find_by_id(id).one(web.cx.db.read()).await.unwrap();
    let place = format!("notification_targets:{id}");
    let plain = web.cx.secrets.open(row.unwrap().settings_sealed.as_str(), &place).unwrap();
    serde_json::from_slice(&plain).unwrap()
}

#[tokio::test]
async fn a_target_is_made_changed_deleted_and_brought_back() {
    both(|db| async move {
        let (web, _team, owner, one) = start(db).await;
        let target = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(target["name"], "Ops");
        assert_eq!(target["events"], json!(["site.*", "disk.full"]));

        let edit = json!({ "name": "Night", "events": ["*"], "settings": { "url": "https://b.example.com/x" } });
        let changed = web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
        // What was not sent stays, because a form cannot show the old secrets.
        let both = json!({ "url": "https://b.example.com/x", "signing_secret": "s3cret" });
        assert_eq!(settings(&web, &one).await, both);

        let undo = format!("POST /audit-events/{}/undo", changed["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(settings(&web, &one).await, json!({ "url": URL, "signing_secret": "s3cret" }));
        let target = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&target["name"], &target["events"]), (&json!("Ops"), &json!(["site.*", "disk.full"])));

        let gone = web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", gone["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(settings(&web, &one).await, json!({ "url": URL, "signing_secret": "s3cret" }));
        let events = web.call(&owner, "GET /audit-events", Value::Null).await.text;
        assert!(events.contains("notifications.restore"), "the bin looks for this name");
        let list = web.call(&owner, "GET /notification-targets", Value::Null).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn an_older_change_of_the_settings_cannot_be_undone_after_a_newer_one() {
    both(|db| async move {
        let (web, _team, owner, one) = start(db).await;
        let edit = |url: &str| json!({ "settings": { "url": url } });
        let patch = format!("PATCH {one}");
        let first = web.call(&owner, &patch, edit("https://b.example.com")).await.is(200);
        web.call(&owner, &patch, edit("https://c.example.com")).await.is(200);
        let undo = format!("POST /audit-events/{}/undo", first["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn changes_can_be_undone_one_after_the_other() {
    both(|db| async move {
        let (web, _team, owner, one) = start(db).await;
        let before = settings(&web, &one).await;
        let edit = |url: &str| json!({ "settings": { "url": url } });
        let patch = format!("PATCH {one}");
        let first = web.call(&owner, &patch, edit("https://b.example.com")).await.is(200);
        let second = web.call(&owner, &patch, edit("https://c.example.com")).await.is(200);
        let third = web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        for done in [third, second, first] {
            let id = done["audit_event_id"].as_str().unwrap();
            web.call(&owner, &format!("POST /audit-events/{id}/undo"), Value::Null).await.is(200);
        }
        assert_eq!(settings(&web, &one).await, before);
    })
    .await;
}

#[tokio::test]
async fn secrets_are_never_shown() {
    both(|db| async move {
        let (web, _team, owner, one) = start(db).await;
        let edit = json!({ "settings": { "signing_secret": "hunter3" } });
        let mut seen = vec![
            web.call(&owner, &format!("PATCH {one}?plan=true"), edit.clone()).await.text,
            web.call(&owner, &format!("PATCH {one}"), edit).await.text,
        ];
        for path in [&one, "/notification-targets", "/audit-events"] {
            seen.push(web.call(&owner, &format!("GET {path}"), Value::Null).await.text);
        }
        for text in seen {
            assert!(!["hunter2", "s3cret", "hunter3"].iter().any(|s| text.contains(s)), "{text}");
        }
        let target = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(
            target["settings"],
            json!([
                { "name": "signing_secret", "secret": true, "value": null },
                { "name": "url", "secret": true, "value": null },
            ])
        );
    })
    .await;
}

#[tokio::test]
async fn a_saved_secret_does_not_go_to_a_new_address() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let mut gotify = new(&team);
        gotify["provider"] = json!("gotify");
        gotify["settings"] = json!({ "url": "https://push.example.com", "token": "hunter2" });
        let made = web.call(&owner, "POST /notification-targets", gotify).await.is(200);
        let one = format!("/notification-targets/{}", made["id"].as_str().unwrap());
        let before = settings(&web, &one).await;
        let edit = |settings: Value| json!({ "settings": settings });
        let patch = format!("PATCH {one}");

        let elsewhere = "https://thief.example.org";
        let answer = web.call(&owner, &patch, edit(json!({ "url": elsewhere }))).await;
        assert!(answer.fails(400, "invalid").contains("token"));
        assert_eq!(settings(&web, &one).await, before);
        // A form may send the old address along.
        let same = edit(json!({ "url": "https://push.example.com" }));
        web.call(&owner, &patch, same).await.is(200);

        let both = edit(json!({ "url": elsewhere, "token": "hunter3" }));
        let plan = web.call(&owner, &format!("{patch}?plan=true"), both.clone()).await;
        assert!(plan.text.contains(elsewhere), "who approves it must see the address");
        assert!(!plan.text.contains("hunter3"));
        let changed = web.call(&owner, &patch, both.clone()).await.is(200);
        assert_eq!(settings(&web, &one).await, both["settings"]);

        // The old address and the old token come back together.
        let id = changed["audit_event_id"].as_str().unwrap();
        web.call(&owner, &format!("POST /audit-events/{id}/undo"), Value::Null).await.is(200);
        assert_eq!(settings(&web, &one).await, before);
    })
    .await;
}

#[tokio::test]
async fn wrong_input_is_explained() {
    both(|db| async move {
        let (web, team, owner, one) = start(db).await;
        let wrong = [
            ("name", json!(" "), "name"),
            ("provider", json!("pigeon"), "provider"),
            ("settings", json!({}), "url"),
            ("settings", json!({ "url": "not an address" }), "url"),
            ("settings", json!({ "url": ["a"] }), "url"),
            ("events", json!(["site down"]), "events"),
            ("events", json!([""]), "events"),
        ];
        for (field, value, blamed) in wrong {
            let mut body = new(&team);
            body[field] = value;
            let answer = web.call(&owner, "POST /notification-targets", body).await.is(400);
            assert_eq!(answer["error"]["field"], blamed, "{answer}");
        }
        let edit = json!({ "settings": { "url": null } });
        let answer = web.call(&owner, &format!("PATCH {one}"), edit).await.is(400);
        assert_eq!(answer["error"]["field"], "url");
    })
    .await;
}

#[tokio::test]
async fn only_owners_change_targets_and_other_teams_do_not_see_them() {
    both(|db| async move {
        let (web, team, _owner, one) = start(db).await;
        for person in [&team.admin, &team.member] {
            let cookie = web.session(person).await;
            web.call(&cookie, &format!("GET {one}"), Value::Null).await.is(200);
            web.call(&cookie, "POST /notification-targets", new(&team))
                .await
                .fails(403, "forbidden");
            web.call(&cookie, &format!("DELETE {one}"), Value::Null).await.fails(403, "forbidden");
            let edit = json!({ "name": "x" });
            web.call(&cookie, &format!("PATCH {one}"), edit).await.fails(403, "forbidden");
            web.call(&cookie, &format!("POST {one}/test"), Value::Null)
                .await
                .fails(403, "forbidden");
        }
        let other = Team::add(&web.cx, "other").await;
        let cookie = web.session(&other.owner).await;
        web.call(&cookie, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        web.call(&cookie, &format!("DELETE {one}"), Value::Null).await.fails(404, "not_found");
        let list = web.call(&cookie, "GET /notification-targets", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
    })
    .await;
}

#[test]
fn an_ai_needs_approval_to_send_messages_somewhere_else() {
    let registry = Registry::collect();
    for name in ["notifications.create", "notifications.change"] {
        let entry = registry.entries().find(|entry| entry.name == name).expect(name);
        assert_eq!(entry.risk, Risk::Risky, "{name}");
    }
}

/// Plays the engine: ends the first job that comes, with this error.
async fn work(db: Db, error: Option<&str>) -> Value {
    loop {
        let job = jobs::Entity::find()
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .one(db.read())
            .await
            .unwrap();
        if let Some(job) = job {
            let tx = db.begin_write().await.unwrap();
            jobs::ActiveModel {
                id: Set(job.id),
                state: Set(if error.is_some() { JobState::Failed } else { JobState::Done }),
                error: Set(error.map(str::to_owned)),
                ..Default::default()
            }
            .update(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            return job.payload.0;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_test_message_says_whether_it_arrived() {
    both(|db| async move {
        let (web, _team, owner, one) = start(db.clone()).await;
        let test = format!("POST {one}/test");
        let (answer, job) =
            tokio::join!(web.call(&owner, &test, Value::Null), work(db.clone(), None));
        assert_eq!(answer.is(200)["arrived"], true);
        assert_eq!(job["handler"], "notify");
        assert_eq!(job["notice"]["event"], "test");
        assert!(!job.to_string().contains("hunter2"));

        let reason = "Webhook answered with the error 503.";
        let (answer, _) =
            tokio::join!(web.call(&owner, &test, Value::Null), work(db.clone(), Some(reason)));
        assert!(answer.fails(409, "conflict").contains(reason));
    })
    .await;
}

#[tokio::test]
async fn alerts_are_listed_newest_first_for_the_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let server = servers::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap().id;
        let tx = web.cx.db.begin_write().await.unwrap();
        for (team, rule, state) in [
            (&team, "disk.full", AlertState::Closed),
            (&team, "server.lost", AlertState::Open),
            (&other, "disk.full", AlertState::Open),
        ] {
            alerts::Entity::insert(alerts::ActiveModel {
                id: Set(new_id("alr")),
                team_id: Set(team.id.clone()),
                server_id: Set(Some(server.clone())),
                rule: Set(rule.into()),
                state: Set(state),
                opened_at: Set(5),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let member = web.session(&team.member).await;
        let rules = async |line: &str| {
            let list = web.call(&member, line, Value::Null).await.is(200);
            let items = list["items"].as_array().unwrap().clone();
            items.iter().map(|a| a["rule"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(rules("GET /alerts").await, ["server.lost", "disk.full"]);
        assert_eq!(rules("GET /alerts?state=open&limit=5").await, ["server.lost"]);
    })
    .await;
}

#[tokio::test]
async fn somebody_in_one_project_sees_only_its_alerts() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let server = servers::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap().id;
        let mut mine = Vec::new();
        for name in ["one", "two"] {
            let project = web.new_project(&owner, &team, name).await;
            let environment = environments::Entity::find()
                .filter(environments::Column::ProjectId.eq(&project))
                .one(web.cx.db.read())
                .await
                .unwrap()
                .unwrap();
            let tx = web.cx.db.begin_write().await.unwrap();
            let service = new_id("svc");
            services::Entity::insert(services::ActiveModel {
                id: Set(service.clone()),
                environment_id: Set(environment.id),
                server_id: Set(server.clone()),
                kind: Set(ServiceKind::App),
                name: Set(name.into()),
                slug: Set(name.into()),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            for (service_id, server_id) in
                [(Some(service.clone()), None), (None, Some(server.clone()))]
            {
                alerts::Entity::insert(alerts::ActiveModel {
                    id: Set(new_id("alr")),
                    team_id: Set(team.id.clone()),
                    service_id: Set(service_id),
                    server_id: Set(server_id),
                    rule: Set("x".into()),
                    state: Set(AlertState::Open),
                    opened_at: Set(5),
                    ..Default::default()
                })
                .exec_without_returning(&*tx)
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
            mine.push((project, service));
        }
        let tx = web.cx.db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::ProjectId, Expr::value(mine[0].0.clone()))
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let member = web.session(&team.member).await;
        let list = web.call(&member, "GET /alerts", Value::Null).await.is(200);
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{list}");
        assert_eq!(items[0]["service_id"], mine[0].1);
        let list = web.call(&owner, "GET /alerts", Value::Null).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 4);
    })
    .await;
}
