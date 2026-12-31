mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{
    entities::jobs,
    sea_orm::{EntityTrait, PaginatorTrait},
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
