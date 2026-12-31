use podnest_db::{
    Db,
    entities::environments,
    kinds::ServiceKind,
    sea_orm::{EntityTrait, sea_query::Expr},
    testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{
        projects::CreateProject,
        services::{ChangeService, CreateService},
    },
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

fn set(id: &str, every_minutes: Option<u32>) -> SetGitPoll {
    SetGitPoll { service_id: id.into(), every_minutes }
}

fn looked(place: &str) -> Looked {
    Looked { at: 5, place: place.into(), seen: Some("abc".into()), fails: 0, problem: None }
}

#[tokio::test]
async fn it_is_off_until_it_is_switched_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone()).await;
        assert_eq!(rule(db.read(), &id).await.unwrap(), None);
        assert!(all(db.read()).await.unwrap().is_empty());
        assert!(run(&cx, &team.member, set(&id, Some(5))).await.is_err());
        // Nobody can make Podnest ask a host all the time.
        for wrong in [0, 1, 7, 1440] {
            let error = run(&cx, &team.owner, set(&id, Some(wrong))).await.unwrap_err();
            assert!(error.public_message().contains("5, 15 or 60"), "{error}");
        }
        done(run(&cx, &team.admin, set(&id, Some(5))).await.unwrap());
        let (_, event) = done(run(&cx, &team.admin, set(&id, Some(60))).await.unwrap());
        assert_eq!(rule(db.read(), &id).await.unwrap(), Some(60));
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(rule(db.read(), &id).await.unwrap(), Some(5));
        assert_eq!(all(db.read()).await.unwrap()[&id], Poll { every_minutes: 5, looked: None });
    })
    .await;
}

#[tokio::test]
async fn switching_it_off_forgets_what_was_seen() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone()).await;
        done(run(&cx, &team.owner, set(&id, Some(5))).await.unwrap());
        let tx = db.begin_write().await.unwrap();
        save_looked(&tx, &id, &looked("here")).await.unwrap();
        tx.commit().await.unwrap();
        // Another interval goes on from there.
        done(run(&cx, &team.owner, set(&id, Some(15))).await.unwrap());
        assert_eq!(last(db.read(), &id).await.unwrap(), Some(looked("here")));
        done(run(&cx, &team.owner, set(&id, None)).await.unwrap());
        assert_eq!(last(db.read(), &id).await.unwrap(), None);
        assert_eq!(rule(db.read(), &id).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn only_code_from_git_can_be_looked_at() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone()).await;
        // The code of a fork is only deployed after a person looked at it.
        let fork = Some("refs/pull/7/head".to_owned());
        let image = SourceSpec { repo: Some("nginx".into()), ..SourceSpec::of(SourceKind::Image) };
        let repo = Some("https://git.example/shop.git".to_owned());
        let fork = SourceSpec { repo, branch: fork, ..SourceSpec::of(SourceKind::Git) };
        for source in [image, fork] {
            let mut change = ChangeService::new(&id);
            change.source = Some(source);
            done(run(&cx, &team.owner, change).await.unwrap());
            assert!(run(&cx, &team.owner, set(&id, Some(5))).await.is_err());
            // Off always works.
            done(run(&cx, &team.owner, set(&id, None)).await.unwrap());
        }
    })
    .await;
}

#[tokio::test]
async fn a_preview_does_not_look_by_itself() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone()).await;
        let tx = db.begin_write().await.unwrap();
        environments::Entity::update_many()
            .col_expr(environments::Column::Kind, Expr::value(EnvironmentKind::Preview))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let error = run(&cx, &team.owner, set(&id, Some(5))).await.unwrap_err();
        assert!(error.public_message().contains("preview"), "{error}");
    })
    .await;
}

/// From then on, whoever can push runs code with the app's secrets.
#[tokio::test]
async fn switching_it_on_needs_the_right_to_deploy_and_a_person() {
    both(|db| async move {
        let (cx, _, id) = app(db.clone()).await;
        let tx = cx.db.begin_write().await.unwrap();
        let needs = set(&id, Some(5)).needs(&tx).await.unwrap();
        assert_eq!(needs.len(), 1);
        assert_eq!(needs[0].0, "deploys.create");
        assert!(set(&id, None).needs(&tx).await.unwrap().is_empty());
        assert_eq!(set(&id, Some(5)).risk(), Risk::Risky);
        assert_eq!(set(&id, None).risk(), Risk::Safe);
    })
    .await;
}
