mod common;

use std::os::unix::fs::PermissionsExt;

use common::Web;
use podnest_actions::{
    areas::servers::{OFFLINE, ONLINE, WAITING},
    testing::Team,
};
use podnest_db::{
    entities::{jobs, servers},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, PaginatorTrait},
    testing::both,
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
        assert_eq!(job.payload.0, json!({ "handler": "system.update", "version": "latest" }));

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
