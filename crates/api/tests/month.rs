//! The last 30 days of a project on one page.

mod common;

use common::Web;
use podnest_actions::{
    areas::backups::{NewBackup, enqueue},
    testing::Team,
};
use podnest_core::{created_at_ms, new_id};
use podnest_db::{
    entities::{alerts, backup_stores, backups, deploys, uptime_checks, visitor_counts},
    kinds::{AlertState, BackupReason, BackupState, DeployState, DeployTrigger, StoreKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

const DAY: i64 = 24 * 60 * 60 * 1000;

/// IDs begin with their time, and `new_id` always takes the real one.
fn id_at(prefix: &str, at_ms: i64, number: i64) -> String {
    const LETTERS: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let time = (0..10).rev().map(|at| LETTERS[(at_ms >> (at * 5)) as usize & 31] as char);
    format!("{prefix}_{}{number:016}", time.collect::<String>())
}

#[tokio::test]
async fn one_page_tells_what_happened_in_a_project() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = |name: &str| {
            json!({
                "environment_id": environments["items"][0]["id"],
                "kind": "app",
                "name": name,
                "source": { "kind": "github", "repo": "someone/app" },
            })
        };
        let shop = web.call(&owner, "POST /services", new("Shop")).await.is(200);
        web.call(&owner, "POST /services", new("Worker")).await.is(200);
        let id = shop["id"].as_str().unwrap().to_owned();
        let now = web.cx.clock.now_ms();

        let tx = web.cx.db.begin_write().await.unwrap();
        for (number, made, state, live) in [
            (1, now - 40 * DAY, DeployState::Ready, Some(now - 40 * DAY)),
            (2, now - DAY, DeployState::Ready, Some(now - DAY)),
            (3, now - DAY, DeployState::Failed, None),
            (4, now - 40 * DAY, DeployState::Failed, None),
            // Somebody went back to this old one.
            (5, now - 50 * DAY, DeployState::Ready, Some(now - 3 * DAY)),
        ] {
            let deploy = deploys::ActiveModel {
                id: Set(id_at("dep", made, number)),
                service_id: Set(id.clone()),
                number: Set(number),
                state: Set(state),
                url_id: Set(format!("shop{number}")),
                settings: Set(Json(json!({}))),
                trigger: Set(DeployTrigger::Manual),
                tries: Set(1),
                live_at: Set(live),
                ..Default::default()
            };
            deploy.insert(&*tx).await.unwrap();
        }
        let store = backup_stores::ActiveModel {
            id: Set("sto_1".into()),
            team_id: Set(team.id.clone()),
            kind: Set(StoreKind::S3),
            name: Set("Away".into()),
            settings_sealed: Set(String::new().into()),
        };
        store.insert(&*tx).await.unwrap();
        for (number, days, state, reason, broken) in [
            (1, 3, BackupState::Done, BackupReason::Schedule, None),
            (2, 2, BackupState::Done, BackupReason::Schedule, Some("It is broken.")),
            (3, 2, BackupState::Failed, BackupReason::Schedule, None),
            (4, 1, BackupState::Done, BackupReason::BeforeRestore, None),
            (5, 31, BackupState::Done, BackupReason::Schedule, None),
        ] {
            let backup = backups::ActiveModel {
                id: Set(id_at("bak", now - days * DAY, number)),
                service_id: Set(Some(id.clone())),
                store_id: Set("sto_1".into()),
                state: Set(state),
                reason: Set(reason),
                verify_result: Set(broken.map(str::to_owned)),
                ..Default::default()
            };
            backup.insert(&*tx).await.unwrap();
        }
        // One that Podnest's own code makes, so that its ID is a real one.
        let new = NewBackup {
            service_id: id.clone(),
            part: None,
            store_id: "sto_1".into(),
            plan_id: None,
            reason: BackupReason::Manual,
            expires_at: None,
        };
        let real = enqueue(&web.cx, &tx, new).await.unwrap();
        let row = backups::Entity::find_by_id(&real).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.state = Set(BackupState::Done);
        row.update(&*tx).await.unwrap();
        for (rule, opened, closed) in [
            ("site.down", now - 50 * DAY, Some(now - 49 * DAY)),
            ("site.down", now - 2 * DAY, Some(now - 2 * DAY + 60_000)),
            ("backup.failed", now - DAY, None),
        ] {
            let alert = alerts::ActiveModel {
                id: Set(new_id("alr")),
                team_id: Set(team.id.clone()),
                service_id: Set(Some(id.clone())),
                rule: Set(rule.into()),
                state: Set(if closed.is_some() { AlertState::Closed } else { AlertState::Open }),
                opened_at: Set(opened),
                closed_at: Set(closed),
                ..Default::default()
            };
            alert.insert(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        for (at, ok) in
            [(now - 40 * DAY, false), (now - DAY, true), (now - 2000, true), (now, false)]
        {
            let check = uptime_checks::ActiveModel {
                id: Set(new_id("upt")),
                service_id: Set(id.clone()),
                at: Set(at),
                ok: Set(ok),
                duration_ms: Set(5),
            };
            let insert = uptime_checks::Entity::insert(check);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        }
        for (day, kind, count) in
            [(1, "visitors", 3), (2, "visitors", 4), (1, "views", 20), (40, "views", 500)]
        {
            let count = visitor_counts::ActiveModel {
                service_id: Set(id.clone()),
                day: Set(now / DAY - day),
                kind: Set(kind.into()),
                name: Set(String::new()),
                count: Set(count),
            };
            let insert = visitor_counts::Entity::insert(count);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        }

        let line = format!("GET /projects/{project}/month");
        let month = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(month["project_name"], "Shop");
        assert_eq!(month["until"], now);
        let app = &month["services"][0];
        assert_eq!(app["name"], "Shop");
        assert_eq!(app["uptime"], 66.66);
        assert_eq!((&app["deploys"], &app["failed_deploys"]), (&json!(2), &json!(1)));
        assert_eq!((&app["backups"], &app["failed_backups"]), (&json!(2), &json!(2)));
        assert_eq!(app["last_backup_at"], created_at_ms(&real).unwrap());
        assert_eq!((&app["visitors"], &app["views"]), (&json!(7), &json!(20)));
        // Nothing is known about this one, and it must not look like 0 or 100 percent.
        let worker = &month["services"][1];
        assert_eq!((&worker["uptime"], &worker["visitors"]), (&Value::Null, &Value::Null));
        let outages = month["outages"].as_array().unwrap();
        assert_eq!(outages.len(), 1, "{outages:?}");
        assert_eq!(outages[0]["from"], now - 2 * DAY);
        assert_eq!(month["more_outages"], 0);

        // One that goes up and down all day. Only the newest are named.
        let many = (0..60).map(|number| alerts::ActiveModel {
            id: Set(new_id("alr")),
            team_id: Set(team.id.clone()),
            service_id: Set(Some(id.clone())),
            rule: Set("site.down".into()),
            state: Set(AlertState::Closed),
            opened_at: Set(now - number * 60_000),
            closed_at: Set(Some(now - number * 60_000 + 30_000)),
            ..Default::default()
        });
        let tx = web.cx.db.begin_write().await.unwrap();
        alerts::Entity::insert_many(many).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let month = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(month["outages"].as_array().unwrap().len(), 50);
        assert_eq!(month["outages"][0]["from"], now);
        assert_eq!(month["more_outages"], 11);

        web.call(&stranger, &line, Value::Null).await.is(404);
    })
    .await;
}
