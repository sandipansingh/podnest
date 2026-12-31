//! Running and stopping a command in a fresh copy of an app.

use podnest_core::{Error, Result};
use podnest_db::{
    Db,
    entities::{command_runs, deploys, environments, jobs, limits, services},
    kinds::{CommandState, DeployState, DeployTrigger, JobKind, JobState, ScopeType, ServiceKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
    values::Json,
};
use serde_json::json;

use super::{RUN, RunCommand, StopCommand};
use crate::{
    Action, Actor, ActorKind, Cx, Outcome, Risk,
    areas::{
        projects::CreateProject,
        services::{CreateService, DeleteService},
        teams::limits::{Amounts, CreateLimit},
    },
    run,
    testing::Team,
};

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
    app: String,
}

fn done<T>(result: Result<Outcome<T>>) -> T {
    match result.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn refused<T>(result: Result<Outcome<T>>) -> String {
    match result {
        Err(error) => error.public_message(),
        Ok(_) => panic!("it was allowed"),
    }
}

impl Shop {
    /// With one app that is live.
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = done(run(&cx, &team.owner, CreateProject::new(&team.id, "My Shop")).await);
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project.id))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let mut shop = Self { cx, team, environment, app: String::new() };
        shop.app = shop.live_app("shop").await;
        shop
    }

    async fn app(&self, name: &str) -> String {
        let new = CreateService::new(&self.environment, ServiceKind::App, name);
        done(run(&self.cx, &self.team.owner, new).await).id
    }

    async fn live_app(&self, name: &str) -> String {
        let id = self.app(name).await;
        let tx = self.cx.db.begin_write().await.unwrap();
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(format!("dep_{name}")),
            service_id: Set(id.clone()),
            number: Set(1),
            state: Set(DeployState::Ready),
            url_id: Set(name.to_owned()),
            settings: Set(Json(json!({ "memory_mb": 512 }))),
            trigger: Set(DeployTrigger::Manual),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let row = services::ActiveModel {
            id: Set(id.clone()),
            live_deploy_id: Set(Some(format!("dep_{name}"))),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn run(&self, who: &Actor, app: &str) -> Result<Outcome<crate::Ref>> {
        run(&self.cx, who, RunCommand::new(app, " npm run migrate ", 60)).await
    }

    async fn stop(&self, id: &str) -> Result<Outcome<crate::Ref>> {
        run(&self.cx, &self.team.admin, StopCommand { id: id.to_owned() }).await
    }

    async fn row(&self, id: &str) -> command_runs::Model {
        command_runs::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn job(&self, id: &str) -> jobs::Model {
        let job = self.row(id).await.job_id.unwrap();
        jobs::Entity::find_by_id(job).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn set(&self, id: &str, state: CommandState) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = command_runs::ActiveModel {
            id: Set(id.to_owned()),
            state: Set(state),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn a_command_becomes_a_job() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = done(shop.run(&shop.team.admin, &shop.app).await).id;
        let row = shop.row(&id).await;
        assert_eq!((row.command.as_str(), row.limit_minutes), ("npm run migrate", 60));
        assert_eq!((row.state, row.version), (CommandState::Waiting, None));
        let job = shop.job(&id).await;
        assert_eq!((job.kind, job.state), (JobKind::Command, JobState::Waiting));
        assert_eq!(job.payload.0, json!({ "handler": RUN, "run_id": id }));
    })
    .await;
}

#[tokio::test]
async fn it_needs_the_right_for_the_terminal() {
    assert_eq!(RunCommand::PERMISSION, "services.terminal");
    assert_eq!(StopCommand::PERMISSION, "services.terminal");
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = done(shop.run(&shop.team.admin, &shop.app).await).id;
        let stop = || StopCommand { id: id.clone() };
        let refused = [
            shop.run(&shop.team.member, &shop.app).await,
            run(&shop.cx, &shop.team.member, stop()).await,
        ];
        for refused in refused {
            assert!(matches!(refused, Err(Error::Forbidden { .. })), "{refused:?}");
        }
        let other = Team::add(&shop.cx, "other").await;
        let refused =
            [shop.run(&other.owner, &shop.app).await, run(&shop.cx, &other.owner, stop()).await];
        for refused in refused {
            assert!(matches!(refused, Err(Error::NotFound { .. })), "{refused:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn an_app_with_folders_of_the_server_needs_the_owner_of_the_install() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        podnest_db::entities::volumes::Entity::insert(podnest_db::entities::volumes::ActiveModel {
            id: Set("vol_1".into()),
            service_id: Set(shop.app.clone()),
            name: Set("files".into()),
            mount_path: Set("/files".into()),
            kind: Set(podnest_db::kinds::VolumeKind::Folder),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let error = shop.run(&shop.team.admin, &shop.app).await.unwrap_err();
        assert!(
            matches!(&error, Error::Forbidden { permission } if permission == "servers.mount"),
            "{error}"
        );
        done(shop.run(&shop.team.owner, &shop.app).await);
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_approval() {
    assert_eq!([RunCommand::RISK, StopCommand::RISK], [Risk::Risky; 2]);
    const { assert!(!RunCommand::AI_MAY_BE_ALLOWED && !StopCommand::AI_MAY_BE_ALLOWED) };
    both(|db| async move {
        let shop = Shop::new(db).await;
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let asked = shop.run(&ai, &shop.app).await.unwrap();
        let Outcome::Waiting { change, .. } = asked else { panic!("it ran") };
        assert_eq!(change.after["command"], "npm run migrate");
        let rows = command_runs::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert!(rows.is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_an_app_that_is_live_can_run_one() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = shop.app("new").await;
        let why = refused(shop.run(&shop.team.owner, &new).await);
        assert!(why.contains("Deploy it first"), "{why}");
        let owner = &shop.team.owner;
        for (command, minutes, wrong) in [
            (" ", 60, "command"),
            ("a\0b", 60, "command"),
            (&*"x".repeat(10_001), 60, "command"),
            ("true", 0, "limit_minutes"),
            ("true", 1441, "limit_minutes"),
        ] {
            let result = run(&shop.cx, owner, RunCommand::new(&shop.app, command, minutes)).await;
            let Err(Error::Invalid { field, .. }) = result else { panic!("{wrong}") };
            assert_eq!(field, wrong);
        }
        done(run(&shop.cx, owner, DeleteService { id: shop.app.clone() }).await);
        assert!(matches!(shop.run(owner, &shop.app).await, Err(Error::NotFound { .. })));
    })
    .await;
}

#[tokio::test]
async fn few_run_at_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(done(shop.run(owner, &shop.app).await).id);
        }
        let why = refused(shop.run(owner, &shop.app).await);
        assert!(why.contains("of this app"), "{why}");
        // One that is being stopped still has its container.
        shop.set(&ids[0], CommandState::Stopping).await;
        refused(shop.run(owner, &shop.app).await);
        shop.set(&ids[0], CommandState::Done).await;
        done(shop.run(owner, &shop.app).await);

        let blog = shop.live_app("blog").await;
        done(shop.run(owner, &blog).await);
        done(shop.run(owner, &blog).await);
        let why = refused(shop.run(owner, &blog).await);
        assert!(why.contains("of this team"), "{why}");
    })
    .await;
}

#[tokio::test]
async fn the_copy_counts_in_the_limits_while_it_is_there() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let limit = |scope, id: &str, memory| CreateLimit::new(scope, id, Amounts::memory(memory));
        // The app itself may be as large as its own limit.
        done(run(&shop.cx, owner, limit(ScopeType::Service, &shop.app, 512)).await);
        done(run(&shop.cx, owner, limit(ScopeType::Environment, &shop.environment, 1024)).await);
        let id = done(shop.run(owner, &shop.app).await).id;
        let why = refused(shop.run(owner, &shop.app).await);
        assert!(why.contains("1024 MB of memory"), "{why}");
        shop.set(&id, CommandState::Failed).await;
        let id = done(shop.run(owner, &shop.app).await).id;
        shop.set(&id, CommandState::Failed).await;

        // An app of two containers needs 1024, and a command as much as one of them.
        let team = done(run(&shop.cx, owner, limit(ScopeType::Team, &shop.team.id, 1536)).await);
        assert!(!team.id.is_empty());
        let environments =
            limits::Entity::delete_many().filter(limits::Column::ScopeId.eq(&shop.environment));
        let tx = shop.cx.db.begin_write().await.unwrap();
        environments.exec(&*tx).await.unwrap();
        let settings = Json(json!({ "memory_mb": 512, "copies": 2 }));
        let row = services::ActiveModel {
            id: Set(shop.app.clone()),
            settings: Set(settings),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        done(shop.run(owner, &shop.app).await);
        assert!(refused(shop.run(owner, &shop.app).await).contains("1536 MB of memory"));
    })
    .await;
}

#[tokio::test]
async fn a_command_that_waits_never_starts_after_it_was_stopped() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = done(shop.run(&shop.team.owner, &shop.app).await).id;
        done(shop.stop(&id).await);
        assert_eq!(shop.row(&id).await.state, CommandState::Stopped);
        assert_eq!(shop.job(&id).await.state, JobState::Canceled);
        assert!(refused(shop.stop(&id).await).contains("over already"));

        // One that runs is ended by `engine`, which still needs its job for that.
        let id = done(shop.run(&shop.team.owner, &shop.app).await).id;
        shop.set(&id, CommandState::Running).await;
        done(shop.stop(&id).await);
        assert_eq!(shop.row(&id).await.state, CommandState::Stopping);
        assert_eq!(shop.job(&id).await.state, JobState::Waiting);
        assert!(refused(shop.stop(&id).await).contains("already"));
    })
    .await;
}
