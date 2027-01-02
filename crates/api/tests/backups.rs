mod common;

use std::time::Duration;

use common::Web;
use podnest_actions::{LOCAL_SERVER, areas::backups::CheckStore, run, testing::Team};
use podnest_db::{
    entities::{backups, environments, jobs, services},
    kinds::{BackupReason, BackupState, JobKind, JobState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

const PASSWORD: &str = "store-password";

/// A database service and a place for its backups.
async fn shop(web: &Web, cookie: &str, team: &Team) -> [String; 2] {
    let project = web.new_project(cookie, team, "Shop").await;
    let db = web.cx.db.read();
    let environment = environments::Entity::find().all(db).await.unwrap();
    let environment = environment.into_iter().find(|one| one.project_id == project).unwrap().id;
    let id = format!("svc_{}", team.id);
    let tx = web.cx.db.begin_write().await.unwrap();
    let service = services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(environment),
        server_id: Set(LOCAL_SERVER.into()),
        kind: Set(ServiceKind::Database),
        name: Set("Shop DB".into()),
        slug: Set(format!("shop-{}", team.id.replace('_', "-"))),
        settings: Set(Json(json!({ "memory_mb": 512 }))),
        ..Default::default()
    };
    services::Entity::insert(service).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    let store = json!({
        "team_id": team.id, "kind": "webdav", "name": "NAS",
        "settings": {
            "url": "https://nas.example.com/backups", "username": "me", "password": PASSWORD,
        },
    });
    let store = web.call(cookie, "POST /backup-stores", store).await.is(200);
    [id, store["id"].as_str().unwrap().to_owned()]
}

/// Ends the newest job, as engine does.
async fn end_job(web: &Web, error: Option<&str>) {
    let tx = web.cx.db.begin_write().await.unwrap();
    let job = jobs::Entity::find().order_by_desc(jobs::Column::Id).one(&*tx).await.unwrap();
    let job = job.unwrap();
    let (id, kind) = (job.payload.0["backup_id"].as_str().unwrap().to_owned(), job.kind);
    let mut job = job.into_active_model();
    job.state = Set(if error.is_some() { JobState::Failed } else { JobState::Done });
    job.error = Set(error.map(str::to_owned));
    job.update(&*tx).await.unwrap();
    if kind == JobKind::Backup {
        let row = backups::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
        let folder = if row.service_id.is_some() { "shop-db" } else { "podnest.install" };
        let mut row = row.into_active_model();
        row.state = Set(if error.is_some() { BackupState::Failed } else { BackupState::Done });
        row.location = Set(Some(format!("{folder}/2027-01-01T03-00Z.backup")));
        row.update(&*tx).await.unwrap();
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_place_never_shows_its_password() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let [_, store] = shop(&web, &owner, &team).await;
        let one = format!("/backup-stores/{store}");
        for line in ["GET /backup-stores".to_owned(), format!("GET {one}")] {
            let answer = web.call(&owner, &line, Value::Null).await;
            assert!(!answer.text.contains(PASSWORD));
            assert!(answer.text.contains("nas.example.com"));
        }
        let shown = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        let secret = json!({ "name": "password", "secret": true, "value": null });
        assert!(shown["settings"].as_array().unwrap().contains(&secret), "{shown}");

        let elsewhere = json!({ "settings": { "url": "https://thief.example.com/" } });
        web.call(&owner, &format!("PATCH {one}"), elsewhere).await.fails(400, "invalid");
        let name = json!({ "name": "Old NAS" });
        web.call(&owner, &format!("PATCH {one}"), name).await.is(200);
        let shown = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(shown["name"], "Old NAS");

        // A plan shows what would happen, and must not show the password either.
        let new = json!({
            "team_id": team.id, "kind": "webdav", "name": "Second",
            "settings": { "url": "https://b.example.com/", "password": PASSWORD },
        });
        let plan = web.call(&owner, "POST /backup-stores?plan=true", new).await;
        assert!(!plan.text.contains(PASSWORD), "{}", plan.text);
        plan.is(200);
        let list = web.call(&owner, "GET /backup-stores", Value::Null).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_backup_is_made_restored_and_deleted() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let [service, store] = shop(&web, &owner, &team).await;
        let new = || json!({ "service_id": service, "store_id": store });
        let done = web.call(&owner, "POST /backups", new()).await.is(200);
        let one = format!("/backups/{}", done["id"].as_str().unwrap());
        let read = async || web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        let shown = read().await;
        assert_eq!((&shown["state"], &shown["reason"]), (&json!("queued"), &json!("manual")));
        assert_eq!((&shown["restore"], &shown["error"]), (&Value::Null, &Value::Null));
        let restore = format!("POST {one}/restore");
        web.call(&owner, &restore, Value::Null).await.fails(409, "conflict");
        end_job(&web, None).await;

        let check = format!("POST {one}/verify");
        assert_eq!(read().await["check"], Value::Null);
        web.call(&owner, &check, Value::Null).await.is(200);
        assert_eq!(read().await["check"]["state"], "waiting");
        web.call(&owner, &check, Value::Null).await.fails(409, "conflict");
        end_job(&web, Some("No room.")).await;
        assert_eq!(read().await["check"]["error"], "No room.");

        web.call(&owner, &restore, Value::Null).await.is(200);
        assert_eq!(read().await["restore"]["state"], "waiting");
        end_job(&web, Some("It did not fit.")).await;
        let shown = read().await;
        assert_eq!(shown["restore"]["error"], "It did not fit.");
        assert_eq!((&shown["state"], &shown["error"]), (&json!("done"), &Value::Null));
        assert_eq!(shown["made_from"], "shop-db");

        let list = web.call(&owner, "GET /backups", Value::Null).await.is(200);
        let reasons: Vec<_> =
            list["items"].as_array().unwrap().iter().map(|one| &one["reason"]).collect();
        assert_eq!(reasons, ["before_restore", "manual"]);

        web.call(&owner, "POST /backups", new()).await.is(200);
        end_job(&web, Some("No space.")).await;
        let filter = format!("GET /backups?service_id={service}&limit=1");
        let list = web.call(&owner, &filter, Value::Null).await.is(200);
        assert_eq!(list["items"][0]["error"], "No space.");
        assert!(list["next"].is_string());

        let long = web.call(&owner, "POST /backups", new()).await.is(200);
        let long = format!("/backups/{}", long["id"].as_str().unwrap());
        web.call(&owner, &format!("POST {long}/stop"), Value::Null).await.is(200);
        let shown = web.call(&owner, &format!("GET {long}"), Value::Null).await.is(200);
        let said = [&shown["state"], &shown["error"]];
        assert_eq!(said, ["failed", "It was stopped by a person."]);
        web.call(&owner, &format!("POST {long}/stop"), Value::Null).await.fails(409, "conflict");

        web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        let missing = "GET /backups/bak_missing";
        web.call(&owner, missing, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_plan_says_when_it_runs_next() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let [service, store] = shop(&web, &owner, &team).await;
        let new = |schedule: &str| {
            json!({
                "service_id": service, "store_id": store, "schedule": schedule,
                "time_zone": "Asia/Kolkata", "keep_count": 7,
            })
        };
        web.call(&owner, "POST /backup-plans", new("daily")).await.fails(400, "invalid");
        let done = web.call(&owner, "POST /backup-plans", new("30 3 * * *")).await.is(200);
        let one = format!("/backup-plans/{}", done["id"].as_str().unwrap());
        let read = async || web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        let (day, now) = (24 * 60 * 60 * 1000, web.cx.clock.now_ms());
        let next = read().await["next_run_at"].as_i64().unwrap();
        assert!(next > now && next <= now + day);
        // 03:30 in India is 22:00 of the day before in UTC.
        assert_eq!(next % day, 22 * 60 * 60 * 1000);

        let off = json!({ "enabled": false, "keep_count": 0 });
        web.call(&owner, &format!("PATCH {one}"), off).await.is(200);
        let shown = read().await;
        assert_eq!((&shown["next_run_at"], &shown["keep_count"]), (&Value::Null, &Value::Null));
        let by_time = json!({ "keep_daily": 7, "keep_monthly": 6 });
        web.call(&owner, &format!("PATCH {one}"), by_time).await.is(200);
        let shown = read().await;
        assert_eq!((&shown["keep_daily"], &shown["keep_monthly"]), (&json!(7), &json!(6)));
        assert_eq!(shown["keep_weekly"], Value::Null);
        let list = web.call(&owner, "GET /backup-plans", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([shown]));

        // The address it calls is never shown.
        assert_eq!(shown["calls"], false);
        for (url, calls) in [("https://hc-ping.com/token", true), ("", false)] {
            let edit = json!({ "call_url": url });
            web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
            let shown = read().await;
            assert_eq!(shown["calls"], calls);
            assert!(!shown.to_string().contains("token"));
        }
        let wrong = json!({ "call_url": "http://127.0.0.1/" });
        web.call(&owner, &format!("PATCH {one}"), wrong).await.fails(400, "invalid");

        // What its newest finished backup leaves out.
        assert_eq!(shown["left_out"], json!([]));
        let names = json!(["the database reports"]);
        let plan_id = done["id"].as_str().unwrap();
        let tx = web.cx.db.begin_write().await.unwrap();
        for (id, state, left_out) in [
            ("bak_1", BackupState::Done, Some(json!([]))),
            ("bak_2", BackupState::Done, Some(names.clone())),
            ("bak_3", BackupState::Failed, None),
        ] {
            let row = backups::ActiveModel {
                id: Set(id.into()),
                plan_id: Set(Some(plan_id.to_owned())),
                service_id: Set(Some(service.clone())),
                store_id: Set(store.clone()),
                state: Set(state),
                reason: Set(BackupReason::Schedule),
                left_out: Set(left_out.map(Json)),
                ..Default::default()
            };
            backups::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        assert_eq!(read().await["left_out"], names);
        let list = web.call(&owner, "GET /backup-plans", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["left_out"], names);
        for (id, shows) in [("bak_1", json!([])), ("bak_2", names), ("bak_3", Value::Null)] {
            let backup = web.call(&owner, &format!("GET /backups/{id}"), Value::Null).await;
            assert_eq!(backup.is(200)["left_out"], shows, "{id}");
        }
        let done = web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        read().await;
    })
    .await;
}

#[tokio::test]
async fn others_see_and_change_nothing() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let [service, store] = shop(&web, &owner, &team).await;
        let backup = json!({ "service_id": service, "store_id": store });
        let backup = web.call(&owner, "POST /backups", backup).await.is(200);
        let backup = format!("/backups/{}", backup["id"].as_str().unwrap());
        end_job(&web, None).await;

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        for list in ["GET /backups", "GET /backup-plans", "GET /backup-stores"] {
            let list = web.call(&stranger, list, Value::Null).await.is(200);
            assert_eq!(list["items"], json!([]));
        }
        for line in [
            format!("GET {backup}"),
            format!("DELETE {backup}"),
            format!("POST {backup}/restore"),
            format!("POST {backup}/verify"),
            format!("GET /backup-stores/{store}"),
            format!("DELETE /backup-stores/{store}"),
        ] {
            web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        }

        // A member of the team may look, but not touch.
        let member = web.session(&team.member).await;
        web.call(&member, &format!("GET {backup}"), Value::Null).await.is(200);
        let restore = format!("POST {backup}/restore");
        web.call(&member, &restore, Value::Null).await.fails(403, "forbidden");
        let check = format!("POST {backup}/verify");
        web.call(&member, &check, Value::Null).await.fails(403, "forbidden");
        web.call("", &format!("GET {backup}"), Value::Null).await.is(401);
    })
    .await;
}

#[tokio::test]
async fn podnest_itself_is_backed_up_like_a_database() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let [_, store] = shop(&web, &owner, &team).await;
        let state = web.call(&owner, "GET /backup-recovery", Value::Null).await.is(200);
        assert_eq!(state, json!({ "state": "no_backup", "file_made_at": null }));

        let plan = json!({ "service_id": "podnest", "store_id": store, "schedule": "0 3 * * *" });
        web.call(&owner, "POST /backup-plans", plan).await.is(200);
        let state = web.call(&owner, "GET /backup-recovery", Value::Null).await.is(200);
        assert_eq!(state["state"], "no_backup", "a plan alone brings nothing back");
        let backup = json!({ "service_id": "podnest", "store_id": store });
        let backup = web.call(&owner, "POST /backups", backup).await.is(200);
        let one = format!("GET /backups/{}", backup["id"].as_str().unwrap());
        let backup = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!((&backup["of_podnest"], &backup["service_id"]), (&json!(true), &Value::Null));
        end_job(&web, None).await;
        let restore = format!("POST /backups/{}/restore", backup["id"].as_str().unwrap());
        let answer = web.call(&owner, &restore, Value::Null).await.fails(409, "conflict");
        assert!(answer.to_string().contains("podnest-admin restore-server"), "{answer}");

        // It belongs to the first team alone.
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, "GET /backup-recovery", Value::Null).await.fails(404, "not_found");
        let list = web.call(&stranger, "GET /backups", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn a_place_can_be_checked_and_says_what_is_wrong() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let [_, store] = shop(&web, &owner, &team).await;
        let check = format!("POST /backup-stores/{store}/check");
        let stranger = Team::add(&web.cx, "other").await;
        let stranger = web.session(&stranger.owner).await;
        web.call(&stranger, &check, Value::Null).await.fails(404, "not_found");

        // Places that hang must not take the room of other checks, however many there are.
        let other = json!({
            "team_id": team.id, "kind": "webdav", "name": "Other",
            "settings": { "url": "https://other.example.com", "username": "me", "password": "x" },
        });
        let other = web.call(&owner, "POST /backup-stores", other).await.is(200);
        for id in [store.as_str(), other["id"].as_str().unwrap(), store.as_str()] {
            run(&web.cx, &team.owner, CheckStore { id: id.to_owned() }).await.unwrap();
        }
        let jobs = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Check));
        let jobs = jobs.all(web.cx.db.read()).await.unwrap();
        assert_eq!(jobs.len(), 2);
        assert!(jobs[0].group_key.is_some() && jobs[0].group_key == jobs[1].group_key);
        let tx = web.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        for error in [None, Some("There is no bucket with this name.")] {
            // What engine does.
            let ends = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let job = jobs::Entity::find()
                        .filter(jobs::Column::Kind.eq(JobKind::Check))
                        .filter(jobs::Column::State.eq(JobState::Waiting));
                    let Some(job) = job.one(web.cx.db.read()).await.unwrap() else { continue };
                    assert_eq!(job.payload.0["store_id"], *store);
                    let mut job = job.into_active_model();
                    job.state =
                        Set(if error.is_some() { JobState::Failed } else { JobState::Done });
                    job.error = Set(error.map(str::to_owned));
                    let tx = web.cx.db.begin_write().await.unwrap();
                    job.update(&*tx).await.unwrap();
                    break tx.commit().await.unwrap();
                }
            };
            let (answer, ()) = tokio::join!(web.call(&owner, &check, Value::Null), ends);
            match error {
                None => assert_eq!(answer.is(200)["finished"], true),
                Some(error) => {
                    let answer = answer.fails(409, "conflict");
                    assert!(answer.to_string().contains(error), "{answer}");
                }
            }
            let list = web.call(&owner, "GET /backup-stores", Value::Null).await.is(200);
            let one = format!("GET /backup-stores/{store}");
            let one = web.call(&owner, &one, Value::Null).await.is(200);
            let error = error.map_or(Value::Null, Value::from);
            assert_eq!((&list["items"][0]["problem"], &one["problem"]), (&error, &error));
        }
    })
    .await;
}

#[tokio::test]
async fn a_database_inside_a_project_is_backed_up_without_a_stop() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let [database, store] = shop(&web, &owner, &team).await;
        let environment = services::Entity::find_by_id(&database).one(web.cx.db.read()).await;
        let new = json!({
            "environment_id": environment.unwrap().unwrap().environment_id,
            "name": "Site",
            "compose": "services:\n  web: { image: 'shop:1' }\n  db: { image: 'postgres:${PG}', volumes: ['data:${DIR}', './a:/a'] }\nvolumes: { data: }\n",
            "env": { "PG": "17", "DIR": "/var/lib/postgresql/data" },
        });
        let id = web.call(&owner, "POST /compose", new).await.is(200)["id"].clone();
        let id = id.as_str().unwrap();
        let databases = format!("GET /compose/{id}/databases");
        let list = web.call(&owner, &databases, Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]), "nothing runs yet");
        let volumes = format!("GET /compose/{id}/volumes");
        let list = web.call(&owner, &volumes, Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]), "none was made yet");
        let part = |service: &str, part: &str| json!({ "service_id": service, "store_id": store, "part": part });
        web.call(&owner, "POST /backups", part(id, "db")).await.fails(409, "conflict");

        // As engine does when a version is live.
        let deploys = format!("POST /services/{id}/deploys");
        let deploy = web.call(&owner, &deploys, json!({})).await.is(200);
        let tx = web.cx.db.begin_write().await.unwrap();
        let service = services::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
        let mut service = service.into_active_model();
        service.live_deploy_id = Set(Some(deploy["id"].as_str().unwrap().to_owned()));
        service.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let list = web.call(&owner, &databases, Value::Null).await.is(200);
        assert_eq!(list["items"], json!([{ "name": "db", "engine": "PostgreSQL" }]));
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &databases, Value::Null).await.fails(404, "not_found");
        let list = web.call(&owner, &volumes, Value::Null).await.is(200);
        let data = json!({
            "name": "data", "service": "db", "path": "/var/lib/postgresql/data", "read_only": false,
        });
        assert_eq!(list["items"], json!([data]), "not the files of the project");
        web.call(&stranger, &volumes, Value::Null).await.fails(404, "not_found");
        let of_database = format!("GET /compose/{database}/databases");
        web.call(&owner, &of_database, Value::Null).await.fails(404, "not_found");

        let why = web.call(&owner, "POST /backups", part(id, "web")).await.fails(409, "conflict");
        assert!(why.contains("Site has no database named web"), "{why}");
        for wrong in [database.as_str(), "podnest"] {
            web.call(&owner, "POST /backups", part(wrong, "db")).await.fails(400, "invalid");
        }
        web.call(&stranger, "POST /backups", part(id, "db")).await.fails(404, "not_found");
        let seen = web.call(&owner, "POST /backups?plan=true", part(id, "db")).await.text;
        assert!(!seen.contains("offline"), "{seen}");
        let made = web.call(&owner, "POST /backups", part(id, "db")).await.is(200);
        end_job(&web, None).await;
        let backup = format!("/backups/{}", made["id"].as_str().unwrap());
        let shown = web.call(&owner, &format!("GET {backup}"), Value::Null).await.is(200);
        assert_eq!((&shown["part"], &shown["service_id"]), (&json!("db"), &json!(id)));

        // It goes into a project only.
        let into = format!("POST {backup}/restore?into={database}");
        let why = web.call(&owner, &into, Value::Null).await.fails(409, "conflict");
        assert!(why.contains("Choose a project"), "{why}");
        let restore = format!("POST {backup}/restore");
        let member = web.session(&team.member).await;
        web.call(&member, &restore, Value::Null).await.fails(403, "forbidden");
        let seen = web.call(&owner, &format!("{restore}?plan=true"), Value::Null).await.is(200);
        let warnings = seen["change"]["warnings"].to_string();
        assert!(warnings.contains("Everything that was saved in db in Site"), "{warnings}");
        assert!(warnings.contains("their passwords stay") && !warnings.contains("offline"));
        web.call(&owner, &restore, Value::Null).await.is(200);
        let list = web.call(&owner, "GET /backups", Value::Null).await.is(200);
        assert_eq!(
            (&list["items"][0]["reason"], &list["items"][0]["part"]),
            (&json!("before_restore"), &json!("db"))
        );

        let mut plan = part(id, "db");
        plan["schedule"] = json!("0 3 * * *");
        web.call(&owner, "POST /backup-plans", plan.clone()).await.is(200);
        let plans = web.call(&owner, "GET /backup-plans", Value::Null).await.is(200);
        assert_eq!(plans["items"][0]["part"], "db");
        plan["part"] = json!("web");
        web.call(&owner, "POST /backup-plans", plan).await.fails(409, "conflict");

        // A project that is stopped has no database that answers.
        web.call(&owner, &format!("POST /services/{id}/stop"), Value::Null).await.is(200);
        let why = web.call(&owner, "POST /backups", part(id, "db")).await.fails(409, "conflict");
        assert!(why.contains("stopped"), "{why}");
    })
    .await;
}
