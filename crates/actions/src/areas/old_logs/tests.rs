use std::time::Duration;

use podnest_db::{
    entities::{environments, jobs, members},
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::{
        databases::{CreateDatabase, NewDatabase},
        projects::CreateProject,
        services::CreateService,
        teams::{members::ChangeMember, roles::CreateRole},
    },
    run,
    testing::Team,
    undo,
};

async fn done<A: Action>(cx: &Cx, actor: &Actor, action: A) -> (A::Output, String) {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn environment(cx: &Cx, team: &Team) -> String {
    let (project, _) = done(cx, &team.owner, CreateProject::new(&team.id, "Shop")).await;
    environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap()
        .id
}

async fn app(cx: &Cx, team: &Team) -> String {
    let new = CreateService::new(environment(cx, team).await, ServiceKind::App, "Shop");
    done(cx, &team.owner, new).await.0.id
}

async fn database(cx: &Cx, team: &Team, engine: &str) -> String {
    let new = CreateDatabase::new(NewDatabase {
        environment_id: environment(cx, team).await,
        server_id: LOCAL_SERVER.into(),
        name: "Orders".into(),
        engine: engine.into(),
        ..Default::default()
    });
    done(cx, &team.owner, new.unwrap()).await.0.id
}

fn set(service_id: &str, on: bool, days: i64) -> SetOldLogs {
    SetOldLogs { service_id: service_id.to_owned(), on, days }
}

fn clear(service_id: &str) -> ClearOldLogs {
    ClearOldLogs { service_id: service_id.to_owned() }
}

#[tokio::test]
async fn it_is_off_until_an_admin_switches_it_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team).await;
        let kept = async || of(db.read(), &shop).await.unwrap();
        assert_eq!(kept().await, None);
        let refused = run(&cx, &team.member, set(&shop, true, 7)).await.unwrap_err();
        assert!(matches!(refused, Error::Forbidden { .. }), "{refused:?}");
        let stranger = Team::add(&cx, "other").await;
        let refused = run(&cx, &stranger.owner, set(&shop, true, 7)).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused:?}");
        for days in [0, -1, MOST_DAYS + 1] {
            let refused = run(&cx, &team.owner, set(&shop, true, days)).await.unwrap_err();
            assert!(matches!(refused, Error::Invalid { .. }), "{refused:?}");
        }
        assert_eq!(kept().await, None);

        // What Docker still has comes along the first time.
        let (_, event) = done(&cx, &team.admin, set(&shop, true, 3)).await;
        let on = Keep { on: true, days: 3, since: 0, cleared_at: 0 };
        assert_eq!(kept().await, Some(on));
        assert_eq!(all(db.read()).await.unwrap(), BTreeMap::from([(shop.clone(), on)]));
        undo(&cx, &team.admin, &event).await.unwrap();
        assert!(!kept().await.unwrap().on);

        // But not what was written while it was off.
        team.clock.advance(Duration::from_secs(5));
        done(&cx, &team.admin, set(&shop, true, 3)).await;
        assert_eq!(kept().await.unwrap().since, cx.clock.now_ms());
    })
    .await;
}

#[tokio::test]
async fn cleared_lines_are_out_of_sight_at_once() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team).await;
        let refused = run(&cx, &team.owner, clear(&shop)).await.unwrap_err();
        assert!(matches!(refused, Error::Conflict { .. }), "{refused:?}");
        done(&cx, &team.owner, set(&shop, true, 7)).await;
        assert!(run(&cx, &team.member, clear(&shop)).await.is_err());

        let (_, event) = done(&cx, &team.admin, clear(&shop)).await;
        let now = cx.clock.now_ms();
        let keep = of(db.read(), &shop).await.unwrap().unwrap();
        assert_eq!(keep, Keep { on: true, days: 7, since: now, cleared_at: now });
        assert_eq!(keep.oldest(now), now);
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        let wanted = json!({ "handler": CLEAR, "service_id": shop });
        assert!(jobs.iter().any(|job| job.payload.0 == wanted));
        assert!(undo(&cx, &team.owner, &event).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn the_log_of_a_database_needs_the_same_right_as_reading_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (shop, orders) = (app(&cx, &team).await, database(&cx, &team, "postgres").await);
        // Whoever may change services and read logs, but not change databases.
        let rights = ["*.read", "services.*"].map(str::to_owned).to_vec();
        let own = done(&cx, &team.owner, CreateRole::new(&team.id, "Apps", rights)).await.0.id;
        let member = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        let member = member.one(db.read()).await.unwrap().unwrap();
        let change = ChangeMember { role_id: Some(own), ..ChangeMember::new(&member.id) };
        done(&cx, &team.owner, change).await;

        done(&cx, &team.member, set(&shop, true, 7)).await;
        let refused = run(&cx, &team.member, set(&orders, true, 7)).await.unwrap_err();
        assert!(refused.public_message().contains("databases.update"), "{refused:?}");
        done(&cx, &team.admin, set(&orders, true, 7)).await;
        // An earlier password may stand in what Docker still has.
        let keep = of(db.read(), &orders).await.unwrap().unwrap();
        assert_eq!(keep.since, cx.clock.now_ms());
        let refused = run(&cx, &team.member, clear(&orders)).await.unwrap_err();
        assert!(refused.public_message().contains("databases.update"), "{refused:?}");
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_a_person_for_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team).await;
        let ai = Actor { kind: ActorKind::Mcp, id: team.key.id.clone(), ip: None };
        let asked = run(&cx, &ai, set(&shop, true, 1)).await.unwrap();
        let Outcome::Waiting { change, .. } = asked else { panic!("it was done at once") };
        assert_eq!(change.warnings.len(), 2, "{:?}", change.warnings);
        assert_eq!(of(db.read(), &shop).await.unwrap(), None);
    })
    .await;
}
