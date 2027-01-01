//! What waits in the queue when an update leaves a feature out. Nothing here reaches Docker.

use std::{sync::Arc, time::Duration};

use podnest_actions::{
    Action, Cx, Feature, Features, LOCAL_SERVER, Outcome,
    areas::{
        moves::{MoveService, MoveState, last_move},
        projects::CreateProject,
        server_safety::{self, ChangeServerSafety, Report, Step},
        servers::ONLINE,
        services::{CreateService, Found},
    },
    run,
    testing::Team,
};
use podnest_core::{Config, new_id};
use podnest_db::{
    Db,
    entities::{environments, jobs, servers},
    kinds::{JobState, ServerKind, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::LocalHost,
    routes::Caddy,
    work::Work,
};
use tokio::time::{sleep, timeout};

async fn act<A: Action>(cx: &Cx, team: &Team, action: A) -> A::Output {
    match run(cx, &team.owner, action).await.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// An install with a second server, which nobody can reach.
async fn install(db: Db) -> (Cx, Team) {
    let (cx, team) = Team::new(db).await;
    let tx = cx.db.begin_write().await.unwrap();
    servers::Entity::insert(servers::ActiveModel {
        id: Set("srv_b".into()),
        name: Set("Second".into()),
        kind: Set(ServerKind::Ssh),
        status: Set(ONLINE.into()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (cx, team)
}

/// Engine after an update to a version that leaves these out.
fn updated(cx: &Cx, off: &[Feature]) -> Work {
    let cx = Cx { features: Features::without(off), ..cx.clone() };
    let config = Config { data_dir: "/nowhere".into(), ..Config::default() };
    let host = Arc::new(LocalHost::new("/nowhere/docker.sock".into(), &config));
    let caddy = Caddy::new("/nowhere/admin.sock".into());
    let builder = Arc::new(Builder::new(&new_id("podnest-test-none"), IDLE).unwrap());
    Work::new(Arc::new(Engine::new(cx, config, host, caddy, builder)))
}

/// Works until the job with this handler has failed, and returns what people read about it.
async fn failure(cx: &Cx, work: &Work, handler: &str) -> String {
    let end = async {
        loop {
            work.look().await.unwrap();
            let all = jobs::Entity::find().all(cx.db.read()).await.unwrap();
            let job = all.into_iter().find(|job| job.payload.0["handler"] == handler).unwrap();
            if job.state == JobState::Failed {
                return job.error.unwrap();
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(60), end).await.expect("the job does not end")
}

async fn began_before(cx: &Cx) {
    let tx = cx.db.begin_write().await.unwrap();
    jobs::Entity::update_many()
        .col_expr(jobs::Column::Tries, Expr::value(1))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// How a move ends that was asked for before the update.
async fn end_of_move(db: Db, begun: bool) -> String {
    let (cx, team) = install(db).await;
    let project = act(&cx, &team, CreateProject::new(&team.id, "Shop")).await.id;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let new = CreateService::new(&environment.id, ServiceKind::App, "Web");
    let app = act(&cx, &team, new).await.id;
    act(&cx, &team, MoveService::new(&app, "srv_b")).await;
    if begun {
        began_before(&cx).await;
    }
    let error = failure(&cx, &updated(&cx, &[Feature::MoveApp]), "move").await;
    let service = Found::find(cx.db.read(), &app).await.unwrap().service;
    assert_eq!(service.server_id, LOCAL_SERVER);
    let last = last_move(cx.db.read(), &app).await.unwrap();
    assert_eq!((last.state, last.error.as_ref()), (Some(MoveState::Failed), Some(&error)));
    error
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_that_has_not_begun_says_that_it_is_planned() {
    both(|db| async move {
        let error = end_of_move(db, false).await;
        assert!(error.contains("is planned"), "{error}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_that_has_begun_goes_on() {
    both(|db| async move {
        // It gets as far as Docker, which is not here.
        let error = end_of_move(db, true).await;
        assert!(!error.contains("planned"), "{error}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_protection_that_nobody_started_yet_is_not_started() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let report = Report { can_change: true, can_update: true, ..Report::default() };
        let tx = cx.db.begin_write().await.unwrap();
        server_safety::save(&tx, "srv_b", &report).await.unwrap();
        tx.commit().await.unwrap();
        let step = Step::CrowdSec { on: true };
        act(&cx, &team, ChangeServerSafety { server_id: "srv_b".into(), step }).await;
        let work = updated(&cx, &[Feature::CrowdSec]);
        let error = failure(&cx, &work, ChangeServerSafety::NAME).await;
        assert!(error.contains("CrowdSec") && error.contains("is planned"), "{error}");
    })
    .await;
}
