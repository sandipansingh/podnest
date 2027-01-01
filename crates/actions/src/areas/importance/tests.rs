use podnest_db::{
    entities::{environments, jobs, services},
    kinds::ServiceKind,
    testing::both,
};

use super::*;
use crate::{Outcome, areas::projects::CreateProject, run, testing::Team, undo};

async fn service(cx: &Cx, team: &Team, kind: ServiceKind) -> services::Model {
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
    let id = new_id("svc");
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
    services::Entity::find_by_id(id).one(cx.db.read()).await.unwrap().unwrap()
}

fn set(service: &services::Model, place: Option<Place>) -> SetImportance {
    SetImportance { service_id: service.id.clone(), place }
}

async fn jobs_named(cx: &Cx, handler: &str) -> usize {
    let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
    jobs.iter().filter(|job| job.payload.0["handler"] == handler).count()
}

async fn asleep(cx: &Cx, service: &services::Model) {
    let tx = cx.db.begin_write().await.unwrap();
    app_sleep::set_asleep(&tx, &service.id, true).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn nothing_is_chosen_until_an_admin_does_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        assert!(all(cx.db.read()).await.unwrap().is_empty());
        assert!(app_sleep::wakeable(cx.db.read()).await.unwrap().is_empty());
        assert!(run(&cx, &team.member, set(&shop, Some(Place::First))).await.is_err());
        let database = service(&cx, &team, ServiceKind::Database).await;
        assert!(run(&cx, &team.owner, set(&database, Some(Place::First))).await.is_err());

        let Outcome::Done { audit_event_id, .. } =
            run(&cx, &team.admin, set(&shop, Some(Place::First))).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        let place = async || of(cx.db.read(), &shop.id).await.unwrap().map(|one| one.place);
        assert_eq!(place().await, Some(Place::First));
        assert!(app_sleep::wakeable(cx.db.read()).await.unwrap().contains(&shop.id));
        assert!(app_sleep::all(cx.db.read()).await.unwrap().is_empty(), "visits do not matter");
        // Caddy needs nothing new for another place.
        run(&cx, &team.admin, set(&shop, Some(Place::Last))).await.unwrap();
        run(&cx, &team.admin, set(&shop, Some(Place::First))).await.unwrap();
        assert_eq!(jobs_named(&cx, APPLY).await, 1);
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert_eq!(place().await, None);
        assert_eq!(jobs_named(&cx, APPLY).await, 2);
        assert_eq!(jobs_named(&cx, app_sleep::WAKE).await, 0, "it did not sleep");
    })
    .await;
}

#[tokio::test]
async fn an_app_that_shall_stay_on_wakes_unless_it_may_sleep_anyway() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let quiet = service(&cx, &team, ServiceKind::App).await;
        let after_minutes = Some(30);
        let sleeps = app_sleep::SetAppSleep { service_id: quiet.id.clone(), after_minutes };
        run(&cx, &team.owner, sleeps).await.unwrap();
        let shop = service(&cx, &team, ServiceKind::App).await;
        for app in [&quiet, &shop] {
            run(&cx, &team.owner, set(app, Some(Place::First))).await.unwrap();
            asleep(&cx, app).await;
            run(&cx, &team.owner, set(app, None)).await.unwrap();
        }
        assert!(!app_sleep::is_waking(cx.db.read(), &quiet.id).await.unwrap());
        assert!(app_sleep::is_waking(cx.db.read(), &shop.id).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_team_hears_of_an_app_once_in_a_while() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        run(&cx, &team.owner, set(&shop, Some(Place::Last))).await.unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        let mut told = Vec::new();
        for now in [1_000, 1_500, 2_001] {
            told.push(tell_again(&tx, &shop.id, now, 1_000).await.unwrap());
        }
        assert_eq!(told, [true, false, true]);
        assert_eq!(of(&*tx, &shop.id).await.unwrap().unwrap().place, Place::Last);
        tx.commit().await.unwrap();
    })
    .await;
}
