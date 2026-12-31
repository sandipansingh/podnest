use podnest_db::{
    entities::environments,
    kinds::{DeployState, DeployTrigger},
    sea_orm::{PaginatorTrait, sea_query::Expr},
    testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{
        crons::{CreateCron, CronSpec},
        projects::CreateProject,
    },
    run,
    testing::Team,
    undo,
};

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

async fn live_version(cx: &Cx, service: &services::Model, number: i64, settings: Value) -> String {
    let id = new_id("dep");
    let tx = cx.db.begin_write().await.unwrap();
    deploys::Entity::insert(deploys::ActiveModel {
        id: Set(id.clone()),
        service_id: Set(service.id.clone()),
        number: Set(number),
        state: Set(DeployState::Ready),
        url_id: Set(id.clone()),
        settings: Set(Json(settings)),
        trigger: Set(DeployTrigger::Manual),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

fn set(service: &services::Model, after_minutes: Option<u32>) -> SetAppSleep {
    SetAppSleep { service_id: service.id.clone(), after_minutes }
}

async fn asleep(cx: &Cx, service: &services::Model) {
    let tx = cx.db.begin_write().await.unwrap();
    set_asleep(&tx, &service.id, true).await.unwrap();
    tx.commit().await.unwrap();
}

async fn jobs_named(cx: &Cx, handler: &str) -> usize {
    let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
    jobs.iter().filter(|job| job.payload.0["handler"] == handler).count()
}

#[tokio::test]
async fn it_is_off_until_an_admin_switches_it_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        assert!(all(cx.db.read()).await.unwrap().is_empty());
        assert!(run(&cx, &team.member, set(&shop, Some(30))).await.is_err());

        let Outcome::Done { audit_event_id, .. } =
            run(&cx, &team.admin, set(&shop, Some(30))).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        let after = async || of(cx.db.read(), &shop.id).await.unwrap().map(|s| s.after_minutes);
        assert_eq!(after().await, Some(30));
        assert_eq!(jobs_named(&cx, APPLY).await, 1);
        // Caddy needs nothing new for another time.
        run(&cx, &team.admin, set(&shop, Some(60))).await.unwrap();
        assert_eq!(jobs_named(&cx, APPLY).await, 1);
        run(&cx, &team.admin, set(&shop, Some(30))).await.unwrap();
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert_eq!(after().await, None);
        assert_eq!(jobs_named(&cx, APPLY).await, 2);
        assert_eq!(jobs_named(&cx, WAKE).await, 0, "it did not sleep");
    })
    .await;
}

#[tokio::test]
async fn an_app_that_must_run_without_visitors_cannot_sleep() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let database = service(&cx, &team, ServiceKind::Database).await;
        assert!(run(&cx, &team.owner, set(&database, Some(30))).await.is_err());

        let shop = service(&cx, &team, ServiceKind::App).await;
        for minutes in [0, LEAST_MINUTES - 1, MOST_MINUTES + 1] {
            assert!(run(&cx, &team.owner, set(&shop, Some(minutes))).await.is_err());
        }
        assert_eq!(blocker(cx.db.read(), &shop).await.unwrap(), None);
        for name in ["copies", "most_copies"] {
            let copied = services::Model { settings: Json(json!({ name: 2 })), ..shop.clone() };
            assert!(blocker(cx.db.read(), &copied).await.unwrap().is_some());
        }

        for reach in ["private", "nobody"] {
            let settings = Json(json!({ "reach": reach }));
            let closed = services::Model { settings, ..shop.clone() };
            assert!(blocker(cx.db.read(), &closed).await.unwrap().is_some());
        }
        // What was changed counts from the next deploy, so the live version decides too.
        let versions = [
            (json!({ "reach": "nobody" }), false),
            (json!({ "copies": 2 }), false),
            (json!({ "most_copies": 2 }), false),
            (json!({ "reach": "public" }), true),
        ];
        for (number, (settings, sleeps)) in (1..).zip(versions) {
            let live = live_version(&cx, &shop, number, settings.clone()).await;
            let shop = services::Model { live_deploy_id: Some(live), ..shop.clone() };
            assert_eq!(blocker(cx.db.read(), &shop).await.unwrap().is_none(), sleeps, "{settings}");
        }

        let job = CronSpec::new("Mail", "0 8 * * *", "send");
        run(&cx, &team.owner, CreateCron::new(shop.id.clone(), job)).await.unwrap();
        let error = run(&cx, &team.owner, set(&shop, Some(30))).await.err().unwrap();
        assert!(error.to_string().contains("scheduled jobs"), "{error}");
        // One that is switched off runs nothing.
        let tx = cx.db.begin_write().await.unwrap();
        crons::Entity::update_many()
            .col_expr(crons::Column::Enabled, Expr::value(false))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        run(&cx, &team.owner, set(&shop, Some(30))).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn many_visitors_wake_an_app_once_and_switching_it_off_does_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        run(&cx, &team.owner, set(&shop, Some(30))).await.unwrap();
        wake(&cx, &shop).await.unwrap();
        assert_eq!(jobs_named(&cx, WAKE).await, 0, "it is awake");

        asleep(&cx, &shop).await;
        assert!(asleep_apps(cx.db.read()).await.unwrap().contains(&shop.id));
        for _ in 0..3 {
            wake(&cx, &shop).await.unwrap();
        }
        assert_eq!(jobs_named(&cx, WAKE).await, 1);
        assert!(is_waking(cx.db.read(), &shop.id).await.unwrap());

        let blog = service(&cx, &team, ServiceKind::App).await;
        run(&cx, &team.owner, set(&blog, Some(30))).await.unwrap();
        asleep(&cx, &blog).await;
        run(&cx, &team.owner, set(&blog, None)).await.unwrap();
        assert!(is_waking(cx.db.read(), &blog.id).await.unwrap());

        let tx = cx.db.begin_write().await.unwrap();
        forget(&tx, &shop.id).await.unwrap();
        forget(&tx, &blog.id).await.unwrap();
        tx.commit().await.unwrap();
        let left = settings::Entity::find()
            .filter(settings::Column::Key.like("app_%sleep:%"))
            .count(cx.db.read());
        assert_eq!(left.await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn one_team_never_takes_all_places_to_wake_up() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for _ in 0..5 {
            let app = service(&cx, &team, ServiceKind::App).await;
            asleep(&cx, &app).await;
            wake(&cx, &app).await.unwrap();
        }
        assert_eq!(jobs_named(&cx, WAKE).await, 3);
        let other = Team::add(&cx, "other").await;
        let theirs = service(&cx, &other, ServiceKind::App).await;
        asleep(&cx, &theirs).await;
        wake(&cx, &theirs).await.unwrap();
        assert!(is_waking(cx.db.read(), &theirs.id).await.unwrap());
    })
    .await;
}
