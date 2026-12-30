use podnest_core::Error;
use podnest_db::{
    Db,
    entities::{environments, jobs, services},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
    values::Json,
};
use serde_json::json;

use super::*;
use crate::{
    Actor, ActorKind, LOCAL_SERVER, Outcome, areas::projects::CreateProject, run, testing::Team,
    undo,
};

async fn service(cx: &Cx, team: &Team, kind: ServiceKind) -> String {
    let project = CreateProject::new(&team.id, "Shop");
    let Outcome::Done { value: project, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits for approval");
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let id = podnest_core::new_id("svc");
    let tx = cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(environment.id),
        server_id: Set(LOCAL_SERVER.to_owned()),
        kind: Set(kind),
        name: Set("Shop".to_owned()),
        slug: Set(id.clone()),
        settings: Set(Json(json!({ "port": 8080 }))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn row(db: &Db, id: &str) -> services::Model {
    services::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap()
}

fn set(service_id: &str, on: bool) -> SetLoginGate {
    SetLoginGate { service_id: service_id.to_owned(), on }
}

#[tokio::test]
async fn an_admin_switches_it_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::App).await;
        assert!(!is_on(&row(&db, &id).await));

        let refused = run(&cx, &team.member, set(&id, true)).await.unwrap_err();
        assert!(matches!(refused, Error::Forbidden { .. }), "{refused:?}");
        let stranger = Team::add(&cx, "other").await;
        let refused = run(&cx, &stranger.owner, set(&id, true)).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused:?}");

        let done = run(&cx, &team.admin, set(&id, true)).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!("it waits") };
        let now = row(&db, &id).await;
        assert!(is_on(&now));
        assert_eq!(now.settings.0["port"], 8080, "the other settings stay");

        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert!(!is_on(&row(&db, &id).await));
    })
    .await;
}

#[tokio::test]
async fn every_switch_tells_engine_to_change_the_routes() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::App).await;
        run(&cx, &team.admin, set(&id, true)).await.unwrap();
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].payload.0, json!({ "handler": APPLY, "service_id": id }));
        assert_eq!(jobs[0].server_id, LOCAL_SERVER);
    })
    .await;
}

#[tokio::test]
async fn an_ai_cannot_open_an_app_to_everyone_by_itself() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::App).await;
        run(&cx, &team.admin, set(&id, true)).await.unwrap();
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let waits = run(&cx, &ai, set(&id, false)).await.unwrap();
        assert!(matches!(waits, Outcome::Waiting { .. }));
        assert!(is_on(&row(&db, &id).await));
    })
    .await;
}

#[tokio::test]
async fn a_database_has_no_visitors_to_ask() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = service(&cx, &team, ServiceKind::Database).await;
        let refused = run(&cx, &team.owner, set(&id, true)).await.unwrap_err();
        assert!(matches!(refused, Error::Conflict { .. }), "{refused:?}");
    })
    .await;
}

#[test]
fn a_damaged_setting_keeps_the_gate_closed() {
    for (settings, on) in [
        (json!({}), false),
        (json!({ "login_gate": null }), false),
        (json!({ "login_gate": false }), false),
        (json!({ "login_gate": true }), true),
        (json!({ "login_gate": "false" }), true),
    ] {
        assert_eq!(on_in(&settings), on, "{settings}");
    }
}
