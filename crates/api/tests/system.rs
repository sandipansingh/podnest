mod common;

use std::os::unix::fs::PermissionsExt;

use common::Web;
use podnest_actions::{
    Actor, ActorKind, Outcome,
    areas::{
        doctor::FixProblem,
        servers::{OFFLINE, ONLINE, WAITING},
    },
    run,
    testing::Team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{api_keys, jobs, servers, settings},
    kinds::JobState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

#[tokio::test]
async fn the_owner_of_the_first_team_starts_an_update() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let look = web.call(&owner, "POST /system/update?plan=true", Value::Null).await.is(200);
        assert_eq!(look["change"]["after"]["version"], "latest");
        assert_eq!(jobs::Entity::find().count(db.read()).await.unwrap(), 0);

        let done = web.call(&owner, "POST /system/update", Value::Null).await.is(200);
        assert!(done["audit_event_id"].is_string());
        let job = jobs::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(done["id"], job.id);
        let asked = json!({ "handler": "system.update", "version": "latest", "automatic": false });
        assert_eq!(job.payload.0, asked);

        let again = web.call(&owner, "POST /system/update", Value::Null).await;
        assert!(again.fails(409, "conflict").contains("already"));
    })
    .await;
}

#[tokio::test]
async fn nobody_else_does() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        for (person, status, code) in [
            (&team.admin, 403, "forbidden"),
            (&team.member, 403, "forbidden"),
            (&other.owner, 404, "not_found"),
        ] {
            let person = web.session(person).await;
            web.call(&person, "POST /system/update", Value::Null).await.fails(status, code);
        }
        web.call("", "POST /system/update", Value::Null).await.fails(401, "signed_out");
        assert_eq!(jobs::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn the_version_page_shows_how_the_last_update_went() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let update = async || {
            web.call(&owner, "GET /system/version", Value::Null).await.is(200)["update"].clone()
        };
        assert_eq!(update().await, Value::Null);

        // The server writes this file, see install/README.md.
        let file = web.folder.path().join("update-status.json");
        let failed = json!({
            "state": "failed", "version": "0.1.0", "tried": "0.2.0",
            "message": "It did not start.", "at": 1_798_668_000,
        });
        std::fs::write(&file, failed.to_string()).unwrap();
        let shown = json!({
            "state": "failed", "tried": "0.2.0",
            "message": "It did not start.", "at": 1_798_668_000_000_i64,
        });
        assert_eq!(update().await, shown);
        // Somebody installed it in a terminal since then, or one after it, or went back on purpose.
        for over in [
            json!({ "state": "failed", "tried": env!("CARGO_PKG_VERSION"), "at": 1 }),
            json!({ "state": "failed", "tried": "0.0.9", "at": 1 }),
            json!({ "state": "failed", "tried": "99.0.0", "at": 1, "went_back": true }),
        ] {
            std::fs::write(&file, over.to_string()).unwrap();
            assert_eq!(update().await, Value::Null, "{over}");
        }

        std::fs::write(web.folder.path().join("update-request"), "latest\n").unwrap();
        assert_eq!(update().await["state"], "waiting");

        std::fs::remove_file(web.folder.path().join("update-request")).unwrap();
        std::fs::write(&file, "{ half").unwrap();
        assert_eq!(update().await, Value::Null);

        let member = web.session(&team.member).await;
        web.call(&member, "GET /system/version", Value::Null).await.is(200);
    })
    .await;
}

async fn finding(web: &Web, cookie: &str, name: &str) -> Value {
    let list = web.call(cookie, "GET /system/doctor", Value::Null).await.is(200);
    let mut found = list.as_array().unwrap().iter().filter(|finding| finding["name"] == name);
    let finding = found.next().unwrap_or_else(|| panic!("no {name} in {list}")).clone();
    assert!(found.next().is_none(), "{name} is there twice");
    // Whoever reads a problem must also learn what to do about it.
    assert_eq!(finding["ok"] == false, finding["fix"].is_string(), "{finding}");
    assert!(!finding["message"].as_str().unwrap().is_empty());
    assert_eq!(finding["can_fix"], false);
    finding
}

#[tokio::test]
async fn the_doctor_finds_what_is_wrong_and_says_what_to_do() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;

        // No engine runs in this test.
        let engine = finding(&web, &owner, "engine").await;
        assert!(engine["fix"].as_str().unwrap().contains("docker restart podnest-engine"));

        assert_eq!(finding(&web, &owner, "key_file").await["ok"], false);
        let key = web.folder.path().join("secret.key");
        std::fs::write(&key, "key").unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(finding(&web, &owner, "key_file").await["ok"], true);
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        let open = finding(&web, &owner, "key_file").await;
        assert!(open["fix"].as_str().unwrap().contains("chmod 600"), "{open}");

        assert_eq!(finding(&web, &owner, "update").await["ok"], true);
        let failed = json!({ "state": "failed", "tried": "0.2.0", "message": "It crashed." });
        std::fs::write(web.folder.path().join("update-status.json"), failed.to_string()).unwrap();
        let update = finding(&web, &owner, "update").await;
        assert!(update["message"].as_str().unwrap().contains("It crashed."), "{update}");
        let over = json!({ "state": "failed", "tried": env!("CARGO_PKG_VERSION") });
        std::fs::write(web.folder.path().join("update-status.json"), over.to_string()).unwrap();
        assert_eq!(finding(&web, &owner, "update").await["ok"], true);

        assert_eq!(finding(&web, &owner, "jobs").await["ok"], true);
        web.call(&owner, "POST /system/update", Value::Null).await.is(200);
        assert_eq!(finding(&web, &owner, "jobs").await["ok"], true);
        team.clock.advance(std::time::Duration::from_secs(60 * 60));
        let owner = web.session(&team.owner).await;
        assert_eq!(finding(&web, &owner, "jobs").await["ok"], false);

        assert_eq!(finding(&web, &owner, "servers").await["ok"], true);
        // One that was just added has not been tried yet.
        for (status, ok) in [(ONLINE, true), (WAITING, true), (OFFLINE, false)] {
            let tx = db.begin_write().await.unwrap();
            let server = servers::Entity::find_by_id("srv_local").one(&*tx).await.unwrap();
            let mut server = server.unwrap().into_active_model();
            server.status = Set(status.to_owned());
            server.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(finding(&web, &owner, "servers").await["ok"], ok, "{status}");
        }
        let lost = finding(&web, &owner, "servers").await;
        assert!(lost["message"].as_str().unwrap().contains("This server"), "{lost}");
    })
    .await;
}

/// What engine writes about the parts that only it can see.
fn engine_found(web: &Web, at: i64, caddy: Value) {
    let found = json!({ "at": at, "findings": [
        caddy,
        { "name": "networks", "ok": true, "message": "Connected.", "fix": null, "can_fix": false },
    ] });
    std::fs::write(web.folder.path().join("doctor.json"), found.to_string()).unwrap();
}

fn stopped_caddy() -> Value {
    json!({ "name": "caddy", "ok": false, "message": "Caddy is stopped.",
            "fix": "Start it by hand.", "can_fix": true })
}

/// Unlike `finding`, this one may have a fix.
async fn caddy(web: &Web, cookie: &str) -> Option<Value> {
    let list = web.call(cookie, "GET /system/doctor", Value::Null).await.is(200);
    list.as_array().unwrap().iter().find(|finding| finding["name"] == "caddy").cloned()
}

const FIX: &str = "POST /system/doctor/caddy/fix";

#[tokio::test]
async fn the_owner_lets_podnest_fix_a_problem() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        // Without an engine that works, nobody could fix it.
        assert_eq!(caddy(&web, &owner).await, None);
        engine_found(&web, web.cx.clock.now_ms(), stopped_caddy());
        web.engine_says("ok").await;

        let found = caddy(&web, &owner).await.unwrap();
        assert_eq!((&found["can_fix"], &found["fixing"]), (&json!(true), &json!(false)));
        // It says what Podnest will do, not what a person would do.
        assert!(found["fix"].as_str().unwrap().starts_with("Podnest can start Caddy"), "{found}");

        let plan = web.call(&owner, &format!("{FIX}?plan=true"), Value::Null).await.is(200);
        assert_eq!(plan["change"]["after"]["fix"], found["fix"]);
        assert_eq!(jobs::Entity::find().count(db.read()).await.unwrap(), 0);

        let done = web.call(&owner, FIX, Value::Null).await.is(200);
        assert!(done["audit_event_id"].is_string());
        let job = jobs::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(done["id"], job.id);
        assert_eq!(job.payload.0, json!({ "handler": "system.fix", "name": "caddy" }));
        assert_eq!(caddy(&web, &owner).await.unwrap()["fixing"], true);
        let again = web.call(&owner, FIX, Value::Null).await;
        assert!(again.fails(409, "conflict").contains("already"));

        // The next look says why it did not help.
        let tx = db.begin_write().await.unwrap();
        let mut job = job.into_active_model();
        job.state = Set(JobState::Failed);
        job.error = Set(Some("Port 443 is in use.".to_owned()));
        job.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let found = caddy(&web, &owner).await.unwrap();
        assert!(found["message"].as_str().unwrap().contains("Port 443 is in use."), "{found}");
        assert_eq!((&found["can_fix"], &found["fixing"]), (&json!(true), &json!(false)));
        web.call(&owner, FIX, Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn only_what_is_broken_and_has_a_fix_is_fixed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        engine_found(&web, web.cx.clock.now_ms(), stopped_caddy());
        let fix = async |name: &str| {
            web.call(&owner, &format!("POST /system/doctor/{name}/fix"), Value::Null).await
        };
        // engine is the part that would do it, and none runs yet.
        assert_eq!(caddy(&web, &owner).await.unwrap()["can_fix"], false);
        fix("caddy").await.fails(409, "conflict");
        assert_eq!(finding(&web, &owner, "disk_space").await["ok"], false);
        fix("disk_space").await.fails(409, "conflict");

        web.engine_says("ok").await;
        fix("networks").await.fails(409, "conflict");
        let by_hand = fix("key_file").await.fails(409, "conflict");
        assert!(by_hand.contains("by itself"), "{by_hand}");
        fix("firewall").await.fails(404, "not_found");

        // What engine wrote long ago says nothing about now.
        engine_found(&web, web.cx.clock.now_ms() - 10 * 60 * 1000, stopped_caddy());
        assert_eq!(caddy(&web, &owner).await, None);
        fix("caddy").await.fails(404, "not_found");
        // A full disk is no reason why engine could not work.
        web.engine_says("disk_full").await;
        let list = web.call(&owner, "GET /system/doctor", Value::Null).await.is(200);
        let disk = list.as_array().unwrap().iter().find(|one| one["name"] == "disk_space");
        assert_eq!(disk.unwrap()["can_fix"], true, "{list}");
        // A person must repair a Caddy that is gone.
        let mut gone = stopped_caddy();
        gone["can_fix"] = json!(false);
        engine_found(&web, web.cx.clock.now_ms(), gone);
        assert_eq!(caddy(&web, &owner).await.unwrap()["fix"], "Start it by hand.");
        fix("caddy").await.fails(409, "conflict");
        assert_eq!(jobs::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn nobody_else_fixes_and_an_ai_must_wait() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        engine_found(&web, web.cx.clock.now_ms(), stopped_caddy());
        web.engine_says("ok").await;
        for (person, status, code) in [
            (&team.admin, 403, "forbidden"),
            (&team.member, 403, "forbidden"),
            (&other.owner, 404, "not_found"),
        ] {
            let person = web.session(person).await;
            web.call(&person, FIX, Value::Null).await.fails(status, code);
        }
        web.call("", FIX, Value::Null).await.fails(401, "signed_out");

        let key = new_id("key");
        let tx = db.begin_write().await.unwrap();
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(key.clone()),
            team_id: Set(team.id.clone()),
            user_id: Set(Some(team.owner.id.clone())),
            name: Set("ai".to_owned()),
            token_hash: Set("not used".to_owned()),
            permissions: Set(Json(json!(["*"]))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let ai = Actor { kind: ActorKind::Mcp, id: key, ip: None };
        let fix = FixProblem { name: "caddy".to_owned() };
        assert!(matches!(run(&web.cx, &ai, fix).await.unwrap(), Outcome::Waiting { .. }));
        assert_eq!(jobs::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn only_the_first_team_sees_the_doctor() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (member, stranger) = (web.session(&team.member).await, web.session(&other.owner).await);
        web.call(&member, "GET /system/doctor", Value::Null).await.is(200);
        web.call(&stranger, "GET /system/doctor", Value::Null).await.fails(404, "not_found");
        web.call("", "GET /system/doctor", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn a_newer_version_is_shown_only_while_podnest_looks_for_one() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let newest = async || {
            web.call(&owner, "GET /system/version", Value::Null).await.is(200)["newest"].clone()
        };
        let found = async |version: &str| {
            let tx = web.cx.db.begin_write().await.unwrap();
            let key = settings::Column::Key.eq("updates.newest");
            settings::Entity::delete_many().filter(key).exec(&*tx).await.unwrap();
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set("updates.newest".to_owned()),
                value: Set(Some(Json(json!({ "version": version, "at": 1 })))),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        };
        let switch = async |on: bool| {
            let body = json!({ "values": { "updates.look": on } });
            web.call(&owner, "PATCH /settings", body).await.is(200);
        };
        assert_eq!(newest().await, Value::Null);
        found("99.0.0").await;
        assert_eq!(newest().await, Value::Null, "it is switched off");
        switch(true).await;
        assert_eq!(newest().await, "99.0.0");
        // Somebody updated since.
        found(env!("CARGO_PKG_VERSION")).await;
        assert_eq!(newest().await, Value::Null);
        found("99.0.0").await;
        switch(false).await;
        assert_eq!(newest().await, Value::Null);
    })
    .await;
}
