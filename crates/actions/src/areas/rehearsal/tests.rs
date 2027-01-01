use podnest_db::{
    Db, entities::environments, kinds::SourceKind, sea_orm::EntityTrait, testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{
        backups::{is_named, is_tried, open_jobs},
        projects::CreateProject,
        services::{CreateService, SourceSpec},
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

fn set(id: &str, on: bool) -> SetRehearsal {
    SetRehearsal { service_id: id.into(), on }
}

#[tokio::test]
async fn it_is_off_until_it_is_switched_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone()).await;
        assert!(!is_on(db.read(), &id).await.unwrap());
        assert!(run(&cx, &team.member, set(&id, true)).await.is_err());

        let plan = crate::preview(&cx, &team.admin, set(&id, true)).await.unwrap();
        assert!(plan.warnings[0].contains("no command"), "{:?}", plan.warnings);
        assert!(!is_on(db.read(), &id).await.unwrap());

        let (_, event) = done(run(&cx, &team.admin, set(&id, true)).await.unwrap());
        assert!(is_on(db.read(), &id).await.unwrap());
        undo(&cx, &team.admin, &event).await.unwrap();
        assert!(!is_on(db.read(), &id).await.unwrap());
        assert_eq!((set(&id, true).risk(), set(&id, false).risk()), (Risk::Safe, Risk::Risky));
    })
    .await;
}

#[tokio::test]
async fn the_copy_and_its_backup_stay_only_while_a_job_needs_them() {
    both(|db| async move {
        let (cx, _, id) = app(db.clone()).await;
        let wanted = Rehearsal {
            deploy_id: "dep_1".into(),
            deploy_number: 3,
            database_id: "svc_db".into(),
            database: "shop-db".into(),
            backup_id: "bak_1".into(),
            state: RehearsalState::Waiting,
            took_ms: None,
            reason: None,
        };
        let begin = async || rehearse_later(&cx, &id, "srv_local", &wanted).await.unwrap();
        begin().await;
        assert_eq!(open_job(db.read(), &id).await.unwrap(), Some(JobState::Waiting));
        let jobs = open_jobs(db.read()).await.unwrap();
        assert!(is_tried(&jobs, "dep_1-rehearsal") && is_named(&jobs, "bak_1"));

        // Another deploy does not end this one.
        let other = Rehearsal { deploy_id: "dep_0".into(), ..wanted.clone() };
        end(&cx, &id, &Rehearsal { state: RehearsalState::Failed, ..other }).await.unwrap();
        forget(&cx, &id, "dep_0").await.unwrap();
        assert_eq!(last(db.read(), &id).await.unwrap(), Some(wanted.clone()));
        let passed = Rehearsal { state: RehearsalState::Passed, ..wanted.clone() };
        end(&cx, &id, &passed).await.unwrap();
        assert_eq!(last(db.read(), &id).await.unwrap(), Some(passed));

        forget(&cx, &id, "dep_1").await.unwrap();
        assert_eq!(last(db.read(), &id).await.unwrap(), None);
        assert_eq!(open_job(db.read(), &id).await.unwrap(), None);
    })
    .await;
}
