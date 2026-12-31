use podnest_db::{
    Db,
    entities::{environments, jobs, services},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use serde_json::json;

use super::*;
use crate::{LOCAL_SERVER, Outcome, areas::projects::CreateProject, run, testing::Team, undo};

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
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn on(db: &Db, id: &str) -> bool {
    let on = is_on(db.read(), id).await.unwrap();
    assert_eq!(all_on(db.read()).await.unwrap().contains(id), on);
    on
}

fn set(service_id: &str, on: bool) -> SetRequestLogs {
    SetRequestLogs { service_id: service_id.to_owned(), on }
}

async fn applies(db: &Db, id: &str) -> usize {
    let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
    let ours = |job: &&jobs::Model| {
        job.payload.0 == json!({ "handler": "routes.apply", "service_id": id })
    };
    jobs.iter().filter(ours).count()
}

#[tokio::test]
async fn it_is_off_until_an_admin_switches_it_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::App).await;
        assert!(!on(&db, &id).await);
        assert!(run(&cx, &team.member, set(&id, true)).await.is_err());
        // Nothing to do, so Caddy is left alone.
        run(&cx, &team.admin, set(&id, false)).await.unwrap();
        assert_eq!(applies(&db, &id).await, 0);

        let Outcome::Done { audit_event_id, .. } =
            run(&cx, &team.admin, set(&id, true)).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert!(on(&db, &id).await);
        assert_eq!(applies(&db, &id).await, 1);
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert!(!on(&db, &id).await);
        assert_eq!(applies(&db, &id).await, 2);
    })
    .await;
}

#[tokio::test]
async fn a_database_has_no_request_log() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::Database).await;
        assert!(run(&cx, &team.owner, set(&id, true)).await.is_err());
    })
    .await;
}
