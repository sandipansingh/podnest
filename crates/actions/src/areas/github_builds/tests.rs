use podnest_core::{Clock, Error};
use podnest_db::{
    Db,
    entities::{audit_events, deploys, environments, jobs},
    kinds::{DeployState, JobState, ServiceKind, SourceKind},
    queue::{self, NewJob},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::json;

use super::*;
use crate::{
    Outcome,
    areas::{
        deploys::CreateDeploy,
        projects::CreateProject,
        services::{CreateService, SourceSpec},
    },
    run,
    testing::Team,
};

struct Waiting {
    cx: Cx,
    team: Team,
    service: String,
    deploy: String,
    folder: Folder,
    _dir: tempfile::TempDir,
}

fn done<T>(outcome: Outcome<T>) -> T {
    match outcome {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// An app with a deploy that `engine` left to GitHub.
async fn waiting(db: Db) -> Waiting {
    let (cx, team) = Team::new(db).await;
    done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap());
    let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
    let mut new = CreateService::new(&environment.id, ServiceKind::App, "Web");
    let repo = Some("https://git.example/shop.git".to_owned());
    new.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Git) });
    let service = done(run(&cx, &team.owner, new).await.unwrap()).id;
    let deploy = done(run(&cx, &team.owner, CreateDeploy::new(&service, None)).await.unwrap()).id;

    let row = find(&cx, &deploy).await;
    let server = Found::find(cx.db.read(), &service).await.unwrap().service.server_id;
    let tx = cx.db.begin_write().await.unwrap();
    let mut change = row.clone().into_active_model();
    change.state = Set(DeployState::Building);
    change.update(&*tx).await.unwrap();
    queue::cancel_waiting(&tx, &deploy_group(&service)).await.unwrap();
    let job = NewJob {
        kind: JobKind::Deploy,
        payload: json!({ "handler": "deploy", "deploy_id": deploy }),
        server_id: server,
        group_key: Some(deploy_group(&service)),
        run_at_ms: cx.clock.now_ms() + WAITS_MS,
    };
    queue::enqueue(&tx, job).await.unwrap();
    tx.commit().await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let folder = Folder::new(dir.path(), &row);
    std::fs::create_dir_all(folder.path()).unwrap();
    std::fs::write(folder.script(), "true").unwrap();
    Waiting { cx, team, service, deploy, folder, _dir: dir }
}

async fn find(cx: &Cx, deploy: &str) -> deploys::Model {
    deploys::Entity::find_by_id(deploy).one(cx.db.read()).await.unwrap().unwrap()
}

impl Waiting {
    async fn send(&self) -> Result<()> {
        let leave = || std::fs::write(self.folder.image(), "image");
        let event = "deploys.github_delivered";
        answered(&self.cx, &Actor::system("github"), &self.folder, &self.deploy, event, leave).await
    }
}

#[tokio::test]
async fn an_answer_wakes_the_deploy_and_counts_once() {
    both(|db| async move {
        let app = waiting(db).await;
        app.send().await.unwrap();
        let jobs = jobs::Entity::find().all(app.cx.db.read()).await.unwrap();
        let job = jobs.iter().find(|job| job.state == JobState::Waiting).unwrap();
        assert_eq!(job.run_at, app.cx.clock.now_ms());
        assert!(matches!(app.send().await, Err(Error::Conflict { .. })));
        let events = audit_events::Entity::find().all(app.cx.db.read()).await.unwrap();
        let sent = events.iter().filter(|event| event.action == "deploys.github_delivered");
        assert_eq!(sent.count(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_newer_deploy_ends_the_one_that_waits_for_github() {
    both(|db| async move {
        let app = waiting(db).await;
        let new = CreateDeploy::new(&app.service, None);
        let newer = done(run(&app.cx, &app.team.owner, new).await.unwrap()).id;
        let old = find(&app.cx, &app.deploy).await;
        assert_eq!(old.state, DeployState::Canceled);
        assert_eq!(old.reason.as_deref(), Some("A newer deploy was started."));
        assert_eq!(find(&app.cx, &newer).await.state, DeployState::Queued);
        assert!(matches!(app.send().await, Err(Error::Conflict { .. })));
        assert!(!app.folder.image().exists());
    })
    .await;
}
