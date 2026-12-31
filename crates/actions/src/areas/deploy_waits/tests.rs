use podnest_db::{
    Db, entities::environments, kinds::ServiceKind, sea_orm::EntityTrait, testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{deploys::CreateDeploy, projects::CreateProject, services::CreateService},
    run,
    testing::Team,
    undo,
};

fn done<T>(outcome: Outcome<T>) -> (T, String) {
    match outcome {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn app(db: Db) -> (Cx, Team, String) {
    let (cx, team) = Team::new(db).await;
    done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap());
    let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
    let mut new = CreateService::new(&environment.id, ServiceKind::App, "Web");
    let repo = Some("https://git.example/shop.git".to_owned());
    new.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Git) });
    let id = done(run(&cx, &team.owner, new).await.unwrap()).0.id;
    (cx, team, id)
}

fn set(id: &str, on: bool, without_tests: bool) -> SetDeployWait {
    SetDeployWait { service_id: id.into(), on, without_tests }
}

/// As if the app came from a GitHub connection.
async fn at_github(cx: &Cx, team: &Team, id: &str) {
    use podnest_db::{
        entities::{connections, sources},
        kinds::ConnectionKind,
        sea_orm::sea_query::Expr,
    };
    let tx = cx.db.begin_write().await.unwrap();
    let row = connections::ActiveModel {
        id: Set("con_1".into()),
        team_id: Set(team.id.clone()),
        kind: Set(ConnectionKind::Git),
        provider: Set("github".into()),
        name: Set("GitHub".into()),
        settings_sealed: Set("sealed".to_owned().into()),
        status: Set("ok".into()),
    };
    connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
    sources::Entity::update_many()
        .col_expr(sources::Column::Kind, Expr::value(SourceKind::Github))
        .col_expr(sources::Column::ConnectionId, Expr::value("con_1"))
        .col_expr(sources::Column::Repo, Expr::value("acme/shop"))
        .filter(sources::Column::ServiceId.eq(id))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn it_is_off_until_it_is_switched_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone()).await;
        assert_eq!(rule(db.read(), &id).await.unwrap(), None);
        let error = run(&cx, &team.owner, set(&id, true, false)).await.unwrap_err();
        assert!(error.public_message().contains("GitHub"), "{error}");

        at_github(&cx, &team, &id).await;
        assert!(run(&cx, &team.member, set(&id, true, false)).await.is_err());
        done(run(&cx, &team.admin, set(&id, true, false)).await.unwrap());
        let strict = Some(Rule { without_tests: false });
        assert_eq!(rule(db.read(), &id).await.unwrap(), strict);
        let (_, event) = done(run(&cx, &team.admin, set(&id, true, true)).await.unwrap());
        assert_eq!(rule(db.read(), &id).await.unwrap(), Some(Rule { without_tests: true }));
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(rule(db.read(), &id).await.unwrap(), strict);

        // An AI needs a person for what lets untested code through.
        assert_eq!(set(&id, true, false).risk(), Risk::Safe);
        assert_eq!(set(&id, true, true).risk(), Risk::Risky);
        assert_eq!(set(&id, false, false).risk(), Risk::Risky);
    })
    .await;
}

#[tokio::test]
async fn a_version_waits_until_somebody_deploys_it_or_switches_it_off() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone()).await;
        at_github(&cx, &team, &id).await;
        done(run(&cx, &team.owner, set(&id, true, false)).await.unwrap());
        let commit = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";
        let waits = Held {
            commit: commit.into(),
            message: Some("Fix cart".into()),
            since: 1,
            state: HeldState::Running,
            tests: vec![Test { name: "unit".into(), url: None }],
            problem: None,
            until: Some(2),
            after: 0,
            passed: None,
        };
        save_held(&cx, &id, Some(&waits)).await.unwrap();
        assert_eq!(held(db.read(), &id).await.unwrap(), Some(waits.clone()));

        done(run(&cx, &team.owner, set(&id, false, false)).await.unwrap());
        assert_eq!(held(db.read(), &id).await.unwrap(), None);

        save_held(&cx, &id, Some(&waits)).await.unwrap();
        let deploy = CreateDeploy::new(&id, Some(commit.into()));
        done(run(&cx, &team.owner, deploy).await.unwrap());
        assert_eq!(held(db.read(), &id).await.unwrap(), None);

        // The branch goes back to it later. The old deploy says nothing about this wait.
        let waits = Held { after: newest_number(db.read(), &id).await.unwrap(), ..waits };
        assert_eq!(waits.after, 1);
        save_held(&cx, &id, Some(&waits)).await.unwrap();
        assert_eq!(held(db.read(), &id).await.unwrap(), Some(waits));
    })
    .await;
}
