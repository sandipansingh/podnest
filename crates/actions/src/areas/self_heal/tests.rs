use podnest_db::{
    entities::{deploys, environments, jobs, services},
    kinds::{DeployState, DeployTrigger},
    testing::both,
};

use super::*;
use crate::{
    Actor, LOCAL_SERVER, Outcome,
    areas::{deploys::set_stopped, projects::CreateProject},
    run,
    testing::Team,
    undo,
};

const MINUTE: i64 = 60_000;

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
    if kind == ServiceKind::App {
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set("dep_1".to_owned()),
            service_id: Set(id.clone()),
            number: Set(1),
            url_id: Set("abcdefghij".to_owned()),
            state: Set(DeployState::Ready),
            trigger: Set(DeployTrigger::Manual),
            settings: Set(Json(json!({}))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let live = services::ActiveModel {
            id: Set(id.clone()),
            live_deploy_id: Set(Some("dep_1".to_owned())),
            ..Default::default()
        };
        services::Entity::update(live).exec(&*tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    id
}

fn set(id: &str, on: bool) -> SetSelfHeal {
    SetSelfHeal { service_id: id.to_owned(), on }
}

/// Saves that `dep_1` does not answer now.
async fn silent(cx: &Cx, id: &str) {
    let mut seen = seen(cx.db.read(), id).await.unwrap().unwrap_or(Seen::new("dep_1"));
    let now = cx.clock.now_ms();
    let silent =
        Silent { container: "abc".into(), since_ms: now - 3 * MINUTE, last_ms: now, times: 3 };
    seen.silent = BTreeMap::from([("dep_1".to_owned(), silent)]);
    let tx = cx.db.begin_write().await.unwrap();
    save_seen(&tx, id, &seen).await.unwrap();
    tx.commit().await.unwrap();
}

async fn heal(cx: &Cx, id: &str, containers: &[&str]) -> Result<()> {
    let action = HealApp {
        service_id: id.to_owned(),
        deploy_id: "dep_1".to_owned(),
        containers: containers.iter().map(|name| (*name).to_owned()).collect(),
    };
    run(cx, &Actor::system("self_heal"), action).await.map(drop)
}

/// The restarts that were ordered are done.
async fn done(cx: &Cx) {
    let tx = cx.db.begin_write().await.unwrap();
    let all = jobs::Entity::update_many().col_expr(jobs::Column::State, JobState::Done.into());
    all.exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

async fn restarts(cx: &Cx) -> usize {
    let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
    jobs.iter().filter(|job| job.payload.0["handler"] == RESTART).count()
}

#[tokio::test]
async fn it_is_off_until_an_admin_switches_it_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        let database = service(&cx, &team, ServiceKind::Database).await;
        assert!(run(&cx, &team.owner, set(&database, true)).await.is_err());
        let worker = services::Entity::find_by_id(&shop).one(cx.db.read()).await.unwrap().unwrap();
        assert_eq!(blocker(&worker), None);
        let settings = Json(json!({ "reach": "nobody" }));
        assert!(blocker(&services::Model { settings, ..worker }).is_some());
        assert!(run(&cx, &team.member, set(&shop, true)).await.is_err());
        assert!(all_on(cx.db.read()).await.unwrap().is_empty());

        let done = run(&cx, &team.admin, set(&shop, true)).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!("it waits for approval") };
        assert_eq!(all_on(cx.db.read()).await.unwrap(), HashSet::from([shop.clone()]));
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert!(!is_on(cx.db.read(), &shop).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn it_restarts_only_what_is_silent_and_only_where_it_may() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        silent(&cx, &shop).await;
        assert!(heal(&cx, &shop, &["dep_1"]).await.is_err(), "it is off");
        run(&cx, &team.owner, set(&shop, true)).await.unwrap();
        for wrong in [&[][..], &["dep_2"], &["dep_1", "dep_2"]] {
            assert!(heal(&cx, &shop, wrong).await.is_err());
        }
        for stopped in [true, false] {
            let tx = cx.db.begin_write().await.unwrap();
            set_stopped(&tx, &shop, stopped).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(heal(&cx, &shop, &["dep_1"]).await.is_err(), stopped);
        }
        assert_eq!(restarts(&cx).await, 1);
        // The next one needs new failed checks.
        assert!(heal(&cx, &shop, &["dep_1"]).await.is_err());

        let tx = cx.db.begin_write().await.unwrap();
        forget(&tx, &shop).await.unwrap();
        tx.commit().await.unwrap();
        assert!(!is_on(cx.db.read(), &shop).await.unwrap());
        assert_eq!(seen(cx.db.read(), &shop).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn switching_it_off_and_on_allows_no_more_restarts() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        run(&cx, &team.owner, set(&shop, true)).await.unwrap();
        for times in 1..=IN_A_ROW {
            silent(&cx, &shop).await;
            heal(&cx, &shop, &["dep_1"]).await.unwrap();
            silent(&cx, &shop).await;
            let error = heal(&cx, &shop, &["dep_1"]).await.unwrap_err();
            let why = if times < IN_A_ROW { "first" } else { "in a row" };
            assert!(error.to_string().contains(why), "one at a time: {error}");
            done(&cx).await;
        }
        run(&cx, &team.owner, set(&shop, false)).await.unwrap();
        run(&cx, &team.owner, set(&shop, true)).await.unwrap();
        silent(&cx, &shop).await;
        let error = heal(&cx, &shop, &["dep_1"]).await.unwrap_err();
        assert!(error.to_string().contains("in a row"), "{error}");
        assert_eq!(restarts(&cx).await, IN_A_ROW as usize);
    })
    .await;
}

#[tokio::test]
async fn a_look_that_took_long_does_not_take_back_a_restart() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App).await;
        run(&cx, &team.owner, set(&shop, true)).await.unwrap();
        silent(&cx, &shop).await;
        let old = seen(cx.db.read(), &shop).await.unwrap().unwrap();
        heal(&cx, &shop, &["dep_1"]).await.unwrap();
        let save = async |before: Option<&Seen>| {
            let tx = cx.db.begin_write().await.unwrap();
            let saved = replace_seen(&tx, &shop, before, &old).await.unwrap();
            tx.commit().await.unwrap();
            saved
        };
        for before in [None, Some(&old)] {
            assert!(!save(before).await);
            assert_eq!(seen(cx.db.read(), &shop).await.unwrap().unwrap().restarts.len(), 1);
        }
        let now = seen(cx.db.read(), &shop).await.unwrap();
        assert!(save(now.as_ref()).await);
    })
    .await;
}

#[test]
fn restarts_that_help_are_limited_too() {
    let mut seen = Seen::new("dep_1");
    let mut now = 0;
    let mut done = 0;
    // It hangs again every 5 minutes, and each restart helps.
    while now < DAY_MS {
        now += 5 * MINUTE;
        if seen.enough(now).is_none() {
            seen.restarted(now);
            seen.in_a_row = 0;
            done += 1;
        }
        let hour = seen.restarts.iter().filter(|at| **at > now - HOUR_MS).count();
        assert!(hour <= IN_AN_HOUR);
    }
    assert_eq!(done, IN_A_DAY);
    assert!(seen.enough(now + DAY_MS).is_none());
}
