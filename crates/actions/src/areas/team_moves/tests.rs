use std::sync::atomic::{AtomicI64, Ordering};

use podnest_core::{Secret, new_id};
use podnest_db::{
    Db,
    entities::{limits, *},
    kinds::{
        BackupReason, BackupState, CommandState, ConnectionKind, CronReason, CronState,
        DeployState, DeployTrigger, JobKind, JobState, ScopeType, ServerKind, SourceKind,
        StoreKind, VolumeKind,
    },
    queue::{self, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder, sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use serde_json::json;

use super::*;
use crate::{
    Actor, ActorKind, LOCAL_SERVER, Outcome,
    areas::{
        app_sleep,
        backups::{RestoreData, hold_data},
        compose::{Content, CreateCompose, Stack, StackSettings},
        databases::{CreateDatabase, NewDatabase},
        deploy_keys::{self, CreateDeployKey, DeleteDeployKey},
        deploy_times::{PlanDeploy, UnplanDeploy, planned},
        deploys::{CreateDeploy, DeployEnv, EnvValue, open_env, seal_env},
        env_vars::{CreateEnvVar, DatabasePart, FromDatabase, fill_others},
        git::{Pushed, received},
        old_logs, pending_changes,
        projects::{CreateProject, RenameProject},
        services::{ChangeService, CreateService, Found as Service, SourceSpec},
        templates::{
            CreateTeamTemplate, InstallTemplate, TeamTemplateContent, UpdateTemplateService,
        },
    },
    run,
    testing::Team,
    undo,
};

/// For versions, which are never numbered twice.
static NUMBER: AtomicI64 = AtomicI64::new(1);

/// An agency with a project, and the team of its client. The boss is Owner in both.
struct Agency {
    db: Db,
    cx: Cx,
    team: Team,
    client: Team,
    boss: Actor,
    project: String,
    production: String,
    app: String,
    database: String,
}

impl Agency {
    /// The project belongs to a team that is not the first one, as most projects of agencies do.
    async fn new(db: Db) -> Self {
        let (cx, first) = Team::new(db.clone()).await;
        let team = Team::add(&cx, "agency").await;
        let client = Team::add(&cx, "client").await;
        Self::with(db, cx, team, client, first.owner).await
    }

    /// The project belongs to the team of the install.
    async fn first(db: Db) -> Self {
        let (cx, team) = Team::new(db.clone()).await;
        let client = Team::add(&cx, "client").await;
        let boss = team.admin.clone();
        Self::with(db, cx, team, client, boss).await
    }

    async fn with(db: Db, cx: Cx, team: Team, client: Team, boss: Actor) -> Self {
        let mut all = Self {
            db,
            cx,
            boss,
            project: String::new(),
            production: String::new(),
            app: String::new(),
            database: String::new(),
            team,
            client,
        };
        for id in [all.team.id.clone(), all.client.id.clone()] {
            all.join(&id, crate::ROLE_OWNER).await;
        }
        all.project = all.go(CreateProject::new(&all.team.id, "Shop")).await.0.id;
        let environments = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&all.project))
            .all(all.db.read());
        all.production = environments.await.unwrap()[0].id.clone();
        all.app = all.new_app(&all.production, "shop").await;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: all.production.clone(),
            server_id: LOCAL_SERVER.into(),
            name: "db".into(),
            engine: "postgres".into(),
            password: Some("correct-horse-battery".into()),
            ..Default::default()
        });
        all.database = all.go(new.unwrap()).await.0.id;
        // The job that starts the database.
        all.finish_jobs().await;
        all
    }

    async fn join(&self, team_id: &str, role: &str) {
        self.save(async |tx| {
            members::Entity::delete_many()
                .filter(members::Column::UserId.eq(&self.boss.id))
                .filter(members::Column::TeamId.eq(team_id))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        self.insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(team_id.into()),
            user_id: Set(self.boss.id.clone()),
            role_id: Set(role.into()),
            ..Default::default()
        })
        .await;
    }

    async fn new_app(&self, environment: &str, name: &str) -> String {
        let mut new = CreateService::new(environment, ServiceKind::App, name);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some("https://git.example/shop.git".into());
        new.source = Some(source);
        new.settings.insert("memory_mb".into(), json!(300));
        self.go(new).await.0.id
    }

    async fn go<A: Action>(&self, action: A) -> (A::Output, String) {
        match run(&self.cx, &self.boss, action).await.unwrap() {
            Outcome::Done { value, audit_event_id } => (value, audit_event_id),
            Outcome::Waiting { .. } => panic!("it waits for approval"),
        }
    }

    async fn over_ssh(&self) {
        let mut change = ChangeService::new(&self.app);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some("git@git.example:acme/shop.git".into());
        change.source = Some(source);
        self.go(change).await;
    }

    fn away(&self) -> MoveProject {
        MoveProject { project_id: self.project.clone(), team_id: self.client.id.clone() }
    }

    async fn refused(&self, actor: &Actor) -> (&'static str, String) {
        let error = run(&self.cx, actor, self.away()).await.err().unwrap();
        assert_eq!(self.team_of_project().await, self.team.id, "a refused move changed something");
        (error.code(), error.public_message())
    }

    /// The move is refused with this text, and the list says the same before.
    async fn blocked(&self, text: &str) {
        let look = self.look().await;
        assert!(look.blockers.iter().any(|one| one.contains(text)), "{:?}", look.blockers);
        let (code, message) = self.refused(&self.boss).await;
        assert_eq!(code, "conflict", "{message}");
        assert!(message.contains(text), "{message}");
    }

    async fn look(&self) -> Look {
        look(&self.cx, &self.boss, &self.away()).await.unwrap()
    }

    async fn free(&self) {
        let look = self.look().await;
        assert!(look.blockers.is_empty() && look.prepare.is_none(), "{look:?}");
    }

    async fn team_of_project(&self) -> String {
        let row = projects::Entity::find_by_id(&self.project).one(self.db.read()).await.unwrap();
        row.unwrap().team_id
    }

    async fn var(&self, kind: ScopeType, scope: &str, name: &str, value: &str) {
        self.go(CreateEnvVar::new(kind, scope, name, Secret::from(value))).await;
    }

    async fn save(&self, work: impl AsyncFnOnce(&WriteTx)) {
        let tx = self.db.begin_write().await.unwrap();
        work(&tx).await;
        tx.commit().await.unwrap();
    }

    async fn insert<E, A>(&self, row: A)
    where
        E: EntityTrait,
        A: ActiveModelTrait<Entity = E> + Send,
    {
        let tx = self.db.begin_write().await.unwrap();
        E::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn setting(&self, key: String, value: serde_json::Value) {
        self.insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(value))),
            ..Default::default()
        })
        .await;
    }

    async fn has_setting(&self, key: &str) -> bool {
        let row = settings::Entity::find().filter(settings::Column::Key.eq(key));
        row.one(self.db.read()).await.unwrap().is_some()
    }

    async fn finish_jobs(&self) {
        self.save(async |tx| {
            jobs::Entity::delete_many().exec(&**tx).await.unwrap();
        })
        .await;
    }

    /// A version with these env vars.
    async fn version(&self, service: &str, live: bool, env: &[(&str, &str)]) -> String {
        let id = new_id("dep");
        let value = |value: &str| EnvValue {
            value: value.into(),
            build_time: false,
            secret: true,
            store: None,
            database: None,
            template: None,
        };
        let env: DeployEnv =
            env.iter().map(|(name, one)| ((*name).to_owned(), value(one))).collect();
        self.insert(deploys::ActiveModel {
            id: Set(id.clone()),
            service_id: Set(service.into()),
            number: Set(NUMBER.fetch_add(1, Ordering::Relaxed)),
            state: Set(DeployState::Ready),
            url_id: Set(id[4..].to_lowercase()),
            env_sealed: Set(Some(seal_env(&self.cx, &id, &env).unwrap())),
            settings: Set(Json(json!({ "memory_mb": 300 }))),
            image: Set(Some(format!("podnest-app/{service}:{id}"))),
            trigger: Set(DeployTrigger::Manual),
            ..Default::default()
        })
        .await;
        if live {
            self.edit_service(service, |row| row.live_deploy_id = Set(Some(id.clone()))).await;
        }
        id
    }

    async fn edit_service(&self, id: &str, edit: impl FnOnce(&mut services::ActiveModel)) {
        let row = self.service(id).await;
        self.save(async |tx| {
            let mut row = row.into_active_model();
            edit(&mut row);
            row.update(&**tx).await.unwrap();
        })
        .await;
    }

    async fn service(&self, id: &str) -> services::Model {
        services::Entity::find_by_id(id).one(self.db.read()).await.unwrap().unwrap()
    }

    async fn connection(&self, team: &str, kind: ConnectionKind) -> String {
        let id = new_id("con");
        self.insert(connections::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(team.into()),
            kind: Set(kind),
            provider: Set("some".into()),
            name: Set("agency login".into()),
            settings_sealed: Set("x".to_owned().into()),
            status: Set("ok".into()),
        })
        .await;
        id
    }

    async fn server(&self, team: Option<&str>) -> String {
        let id = new_id("srv");
        self.insert(servers::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(team.map(Into::into)),
            name: Set("box".into()),
            kind: Set(ServerKind::Ssh),
            roles: Set(Json(json!(["apps"]))),
            builds_at_once: Set(1),
            status: Set("ready".into()),
            ..Default::default()
        })
        .await;
        id
    }

    async fn store(&self) -> String {
        let id = new_id("sto");
        self.insert(backup_stores::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.team.id.clone()),
            kind: Set(StoreKind::S3),
            name: Set("agency bucket".into()),
            settings_sealed: Set("x".to_owned().into()),
        })
        .await;
        id
    }
}

#[tokio::test]
async fn a_project_moves_with_everything_in_it_and_back() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let live = all.version(&all.app, true, &[]).await;
        let before = all.service(&all.app).await;
        all.free().await;
        let (_, event) = all.go(all.away()).await;

        assert_eq!(all.team_of_project().await, all.client.id);
        let after = all.service(&all.app).await;
        assert_eq!(after.live_deploy_id, Some(live));
        assert_eq!((after.id, after.environment_id), (before.id, before.environment_id));
        // Nothing starts again.
        assert!(jobs::Entity::find().all(db.read()).await.unwrap().is_empty());

        // The people of the old team cannot even see it, those of the new one can use it.
        let rename = |name: &str| RenameProject { id: all.project.clone(), name: name.into() };
        let error = run(&all.cx, &all.team.owner, rename("Mine")).await.err().unwrap();
        assert_eq!(error.code(), "not_found");
        run(&all.cx, &all.client.owner, rename("Shop")).await.unwrap();

        // Undo is the same change the other way.
        undo(&all.cx, &all.boss, &event).await.unwrap();
        assert_eq!(all.team_of_project().await, all.team.id);
        let error = run(&all.cx, &all.client.owner, rename("Mine")).await.err().unwrap();
        assert_eq!(error.code(), "not_found");
    })
    .await;
}

#[tokio::test]
async fn it_takes_rights_in_both_teams() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        // Only in one of the teams: the other one stays unknown.
        assert_eq!(all.refused(&all.team.owner).await.0, "not_found");
        assert_eq!(all.refused(&all.client.owner).await.0, "not_found");
        // A key belongs to one team, also when its owner is in both.
        assert_eq!(all.refused(&all.team.key).await.0, "not_found");
        let ai = Actor { kind: ActorKind::Mcp, ..all.team.key.clone() };
        assert_eq!(all.refused(&ai).await.0, "not_found");

        for (here, there) in
            [(crate::ROLE_MEMBER, crate::ROLE_OWNER), (crate::ROLE_OWNER, crate::ROLE_MEMBER)]
        {
            all.join(&all.team.id, here).await;
            all.join(&all.client.id, there).await;
            let member = all.refused(&all.boss).await;
            assert_eq!(member.0, "forbidden", "{here} {there}");
            let error = look(&all.cx, &all.boss, &all.away()).await.err().unwrap();
            assert_eq!(error.code(), "forbidden");
        }
        assert!(look(&all.cx, &all.team.owner, &all.away()).await.is_err());
        let same = MoveProject { project_id: all.project.clone(), team_id: all.team.id.clone() };
        all.join(&all.team.id, crate::ROLE_OWNER).await;
        assert_eq!(run(&all.cx, &all.boss, same).await.err().unwrap().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_undo_needs_the_same_rights_the_other_way() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let (_, event) = all.go(all.away()).await;
        all.join(&all.client.id, crate::ROLE_MEMBER).await;
        assert!(undo(&all.cx, &all.boss, &event).await.is_err());
        assert!(undo(&all.cx, &all.team.owner, &event).await.is_err());
        assert_eq!(all.team_of_project().await, all.client.id);
    })
    .await;
}

#[tokio::test]
async fn a_running_version_with_a_shared_value_of_the_old_team_stays() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.var(ScopeType::Team, &all.team.id, "MAIL_KEY", "agency-mail-key").await;
        all.var(ScopeType::Service, &all.app, "OWN", "own-value").await;
        all.var(ScopeType::Project, &all.project, "HOST", "shop-host").await;
        all.version(
            &all.app,
            true,
            &[
                ("MAIL_KEY", "agency-mail-key"),
                ("OWN", "own-value"),
                ("HOST", "shop-host"),
                ("EMPTY", ""),
            ],
        )
        .await;
        all.blocked("MAIL_KEY").await;
        let said = all.look().await.blockers.join(" ");
        assert!(!said.contains("agency-mail-key") && !said.contains("OWN"), "{said}");

        // A value that nobody can place counts as the old team's.
        all.save(async |tx| {
            env_vars::Entity::delete_many()
                .filter(env_vars::Column::ScopeType.eq(ScopeType::Team))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        all.blocked("MAIL_KEY").await;

        // The way out: the project gets a value of its own, and is deployed with it.
        all.var(ScopeType::Environment, &all.production, "MAIL_KEY", "client-mail-key").await;
        all.blocked("MAIL_KEY").await;
        all.version(&all.app, true, &[("MAIL_KEY", "client-mail-key")]).await;
        assert!(all.look().await.blockers.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_value_counts_as_own_only_for_the_app_that_has_it() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let other = all.new_app(&all.production, "other").await;
        all.var(ScopeType::Service, &other, "KEY", "of-the-other").await;
        all.version(&all.app, true, &[("KEY", "of-the-other")]).await;
        all.blocked("KEY").await;
    })
    .await;
}

#[tokio::test]
async fn earlier_versions_with_a_shared_value_go_first() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let old = all.version(&all.app, false, &[("MAIL_KEY", "agency-mail-key")]).await;
        let fine = all.version(&all.app, false, &[]).await;
        all.version(&all.app, true, &[]).await;
        let look = all.look().await;
        assert!(look.blockers.is_empty(), "{look:?}");
        assert_eq!(look.prepare.as_ref().map(|one| (one.versions, one.networks)), Some((1, 0)));
        assert!(all.refused(&all.boss).await.1.contains("Prepare"));

        let prepare =
            || PrepareMove { project_id: all.project.clone(), team_id: all.client.id.clone() };
        assert!(run(&all.cx, &all.team.owner, prepare()).await.is_err());
        all.go(prepare()).await;
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(jobs[0].payload.0["project_id"], *all.project);
        let look = all.look().await;
        assert!(look.preparing, "{look:?}");
        // Neither twice, nor the move meanwhile.
        assert_eq!(run(&all.cx, &all.boss, prepare()).await.err().unwrap().code(), "conflict");
        assert!(all.refused(&all.boss).await.1.contains("prepared"));

        let rows = versions_to_remove(&all.cx, db.read(), &all.project).await.unwrap();
        assert_eq!(rows, std::slice::from_ref(&old));
        all.save(async |tx| forget_version(tx, &old).await.unwrap()).await;
        all.finish_jobs().await;
        all.free().await;
        all.go(all.away()).await;
        let rows = deploys::Entity::find().order_by_asc(deploys::Column::Id);
        for row in rows.all(db.read()).await.unwrap() {
            assert_eq!(row.id == old, row.env_sealed.is_none());
            assert_eq!(row.id == old, row.state != DeployState::Ready);
        }
        assert_ne!(fine, old);
    })
    .await;
}

#[tokio::test]
async fn what_is_in_the_bin_gives_nothing_away_either() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let other = all.new_app(&all.production, "other").await;
        // Even the version that would run after a restore.
        let old = all.version(&other, true, &[("MAIL_KEY", "agency-mail-key")]).await;
        all.edit_service(&other, |row| row.deleted_at = Set(Some(1))).await;
        let look = all.look().await;
        assert_eq!(look.prepare.map(|one| one.versions), Some(1), "{:?}", look.blockers);
        all.save(async |tx| forget_version(tx, &old).await.unwrap()).await;
        assert_eq!(all.service(&other).await.live_deploy_id, None);
        all.free().await;
    })
    .await;
}

#[tokio::test]
async fn an_env_var_from_a_secret_store_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.var(ScopeType::Service, &all.app, "TOKEN", "x").await;
        let store = all.connection(&all.team.id, ConnectionKind::Secrets).await;
        all.save(async |tx| {
            env_vars::Entity::update_many()
                .col_expr(env_vars::Column::ConnectionId, Expr::value(store.clone()))
                .filter(env_vars::Column::Name.eq("TOKEN"))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        all.blocked("TOKEN").await;
    })
    .await;
}

#[tokio::test]
async fn nothing_may_be_going_on() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let deploy = all.version(&all.app, false, &[]).await;
        let volume = new_id("vol");
        all.insert(volumes::ActiveModel {
            id: Set(volume.clone()),
            service_id: Set(all.app.clone()),
            name: Set("files".into()),
            mount_path: Set("/files".into()),
            kind: Set(VolumeKind::Volume),
            ..Default::default()
        })
        .await;
        let by_id = json!({ "handler": "x", "deploy_id": deploy });
        let deep = json!({ "handler": "x", "all": [{ "volume": volume }] });
        let nothing = json!({ "handler": "x" });
        for (payload, group, state) in [
            (by_id, None, JobState::Waiting),
            (deep, None, JobState::Running),
            (nothing.clone(), Some(format!("switch:{}", all.app)), JobState::Waiting),
            (nothing.clone(), Some(all.database.clone()), JobState::Running),
        ] {
            all.save(async |tx| {
                let job = NewJob {
                    kind: JobKind::Backup,
                    payload,
                    server_id: LOCAL_SERVER.into(),
                    group_key: group,
                    run_at_ms: 0,
                };
                let id = queue::enqueue(tx, job).await.unwrap();
                let row =
                    jobs::ActiveModel { id: Set(id), state: Set(state), ..Default::default() };
                row.update(&**tx).await.unwrap();
            })
            .await;
            all.blocked("going on").await;
            all.finish_jobs().await;
        }
        // Somebody else's work does not count.
        all.save(async |tx| {
            let job = NewJob {
                kind: JobKind::Backup,
                payload: json!({ "handler": "x", "service_id": "svc_other" }),
                server_id: LOCAL_SERVER.into(),
                group_key: Some("repair:local".into()),
                run_at_ms: 0,
            };
            queue::enqueue(tx, job).await.unwrap();
        })
        .await;
        all.free().await;

        all.save(async |tx| {
            let row = deploys::ActiveModel {
                id: Set(deploy.clone()),
                state: Set(DeployState::Building),
                ..Default::default()
            };
            row.update(&**tx).await.unwrap();
        })
        .await;
        all.blocked("going on").await;
    })
    .await;
}

#[tokio::test]
async fn an_open_preview_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.insert(previews::ActiveModel {
            id: Set(new_id("prv")),
            service_id: Set(all.app.clone()),
            environment_id: Set(all.production.clone()),
            pull_request: Set(7),
            branch: Set("feature".into()),
            closed_at: Set(None),
        })
        .await;
        all.blocked("preview").await;
    })
    .await;
}

#[tokio::test]
async fn the_new_team_must_be_able_to_use_the_servers() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let own = all.server(Some(&all.team.id)).await;
        let theirs = all.server(Some(&all.client.id)).await;
        let of_all = all.server(None).await;
        all.edit_service(&all.app, |row| row.server_id = Set(own.clone())).await;
        all.blocked("box").await;
        for fine in [&theirs, &of_all] {
            all.edit_service(&all.app, |row| row.server_id = Set(fine.clone())).await;
            all.free().await;
        }
        // Also further copies, and a server that it has just left.
        all.setting(format!("moved:{}", all.app), json!([{ "server_id": own }])).await;
        all.blocked("box").await;
        all.save(async |tx| {
            settings::Entity::delete_many()
                .filter(settings::Column::Key.starts_with("moved:"))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        all.insert(service_servers::ActiveModel {
            id: Set(new_id("ssv")),
            service_id: Set(all.app.clone()),
            server_id: Set(own.clone()),
            replicas: Set(1),
        })
        .await;
        all.blocked("box").await;
    })
    .await;
}

#[tokio::test]
async fn what_only_the_old_team_was_allowed_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let folder = new_id("vol");
        all.insert(volumes::ActiveModel {
            id: Set(folder.clone()),
            service_id: Set(all.app.clone()),
            name: Set("folder".into()),
            mount_path: Set("/data".into()),
            kind: Set(VolumeKind::Folder),
            marker_id: Set(Some("/srv/data".into())),
            ..Default::default()
        })
        .await;
        all.blocked("folder").await;
        all.save(async |tx| {
            volumes::Entity::delete_by_id(&folder).exec(&**tx).await.unwrap();
        })
        .await;
        all.free().await;

        // The same in a Compose project, in its settings or only in the version that runs.
        let settings = json!({ "memory_mb": 300, "server_folders": ["/srv/data"] });
        all.edit_service(&all.app, |row| row.settings = Set(Json(settings.clone()))).await;
        all.blocked("folder").await;
        all.edit_service(&all.app, |row| row.settings = Set(Json(json!({})))).await;
        let live = all.version(&all.app, true, &[]).await;
        all.free().await;
        all.save(async |tx| {
            let row = deploys::ActiveModel {
                id: Set(live.clone()),
                settings: Set(Json(settings.clone())),
                ..Default::default()
            };
            row.update(&**tx).await.unwrap();
        })
        .await;
        all.blocked("folder").await;
        all.edit_service(&all.app, |row| row.live_deploy_id = Set(None)).await;

        all.setting(format!("gpu:{}", all.app), json!(1)).await;
        all.blocked("graphics").await;
        all.save(async |tx| {
            settings::Entity::delete_many()
                .filter(settings::Column::Key.starts_with("gpu:"))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        all.setting(format!("host_network:{}", all.app), json!("net_0")).await;
        all.blocked("server's own network").await;
        all.save(async |tx| {
            settings::Entity::delete_many()
                .filter(settings::Column::Key.starts_with("host_network:"))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        let port = json!([{ "server": 25, "container": 25, "protocol": "tcp" }]);
        all.setting(format!("ports:{}", all.app), port).await;
        all.blocked("1024").await;
    })
    .await;
}

#[tokio::test]
async fn a_range_with_the_private_network_never_leaves_the_first_team() {
    both(|db| async move {
        let all = Agency::first(db.clone()).await;
        let range = |subnet: &'static str| {
            let production = all.production.clone();
            let all = &all;
            async move {
                all.save(async |tx| {
                    let row = environments::ActiveModel {
                        id: Set(production),
                        network_subnet: Set(Some(subnet.into())),
                        ..Default::default()
                    };
                    row.update(&**tx).await.unwrap();
                })
                .await;
            }
        };
        // No network was made yet, so the next one is a strict one.
        all.free().await;
        for private in ["10.211.128.0/26", "10.211.255.192/26", "nonsense"] {
            range(private).await;
            let look = all.look().await;
            assert_eq!(look.prepare.map(|one| (one.versions, one.networks)), Some((0, 1)));
            assert_eq!(all.refused(&all.boss).await.0, "conflict");
        }
        range("10.211.127.128/26").await;
        all.free().await;
        all.go(all.away()).await;
    })
    .await;
}

#[tokio::test]
async fn a_certificate_of_the_old_team_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let certificate = new_id("crt");
        all.insert(certificates::ActiveModel {
            id: Set(certificate.clone()),
            team_id: Set(all.team.id.clone()),
            name: Set("agency".into()),
            chain: Set("x".into()),
            key_sealed: Set("x".to_owned().into()),
            expires_at: Set(1),
        })
        .await;
        all.insert(domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(all.app.clone()),
            host: Set("shop.example".into()),
            path: Set("/".into()),
            certificate_id: Set(Some(certificate)),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set("ok".into()),
            ..Default::default()
        })
        .await;
        all.blocked("shop.example").await;
    })
    .await;
}

#[tokio::test]
async fn a_setting_that_nobody_thought_of_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let connection = all.connection(&all.team.id, ConnectionKind::Dns).await;
        let theirs = all.connection(&all.client.id, ConnectionKind::Dns).await;
        all.setting(format!("new_thing:{}", all.app), json!({ "of": [theirs] })).await;
        all.free().await;
        all.setting(format!("new_kind:{}", all.project), json!({ "a": [{ connection: 1 }] })).await;
        all.blocked("new_kind").await;
        // The same in the settings of a service.
        all.save(async |tx| {
            settings::Entity::delete_many()
                .filter(settings::Column::Key.starts_with("new_"))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        let connection = all.connection(&all.team.id, ConnectionKind::Dns).await;
        let settings = json!({ "memory_mb": 300, "new_thing": connection });
        all.edit_service(&all.app, |row| row.settings = Set(Json(settings))).await;
        all.blocked("shop").await;
    })
    .await;
}

#[tokio::test]
async fn what_belongs_to_the_old_team_is_cut_and_named_first() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let git = all.connection(&all.team.id, ConnectionKind::Git).await;
        let images = all.connection(&all.team.id, ConnectionKind::Registry).await;
        all.save(async |tx| {
            sources::Entity::update_many()
                .col_expr(sources::Column::ConnectionId, Expr::value(git.clone()))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        let settings = json!({
            "memory_mb": 300,
            "registries": [images],
            "base_images": [{ "image": "agency/base", "connection_id": images }],
            "submodules": [{ "repo": "agency/lib", "connection_id": git }],
        });
        all.edit_service(&all.app, |row| row.settings = Set(Json(settings))).await;
        let logs = all.connection(&all.team.id, ConnectionKind::Logs).await;
        let export = format!("log_export:{}", all.app);
        all.setting(export.clone(), json!({ logs: 1 })).await;
        // It would deploy by itself, with the shared env vars of the new team.
        let updates = format!("image_updates:{}", all.app);
        all.setting(updates.clone(), json!({ "at": 3 })).await;

        // Backups, with the plan that makes them and a version that has one.
        let (store, plan, backup) = (all.store().await, new_id("bpl"), new_id("bak"));
        all.insert(backup_plans::ActiveModel {
            id: Set(plan.clone()),
            service_id: Set(Some(all.database.clone())),
            store_id: Set(store.clone()),
            schedule: Set("0 3 * * *".into()),
            time_zone: Set("UTC".into()),
            enabled: Set(true),
            ..Default::default()
        })
        .await;
        all.insert(backups::ActiveModel {
            id: Set(backup.clone()),
            plan_id: Set(Some(plan)),
            service_id: Set(Some(all.database.clone())),
            store_id: Set(store),
            state: Set(BackupState::Done),
            reason: Set(BackupReason::Schedule),
            ..Default::default()
        })
        .await;
        let version = all.version(&all.app, true, &[]).await;
        let tag = new_id("tag");
        all.insert(tags::ActiveModel {
            id: Set(tag.clone()),
            team_id: Set(all.team.id.clone()),
            name: Set("retainer".into()),
            color: Set("red".into()),
        })
        .await;
        all.insert(service_tags::ActiveModel {
            id: Set(new_id("stg")),
            service_id: Set(all.app.clone()),
            tag_id: Set(tag),
        })
        .await;
        all.insert(deploy_hooks::ActiveModel {
            id: Set(new_id("hok")),
            service_id: Set(all.app.clone()),
            name: Set("ci".into()),
            token_hash: Set("x".into()),
            last_used_at: Set(None),
        })
        .await;
        // Somebody who may only see this project, in two ways, and a key.
        for (project, environment) in [(Some(&all.project), None), (None, Some(&all.production))] {
            all.insert(members::ActiveModel {
                id: Set(new_id("mbr")),
                team_id: Set(all.team.id.clone()),
                user_id: Set(all.client.member.id.clone()),
                role_id: Set(crate::ROLE_ADMIN.into()),
                project_id: Set(project.cloned()),
                environment_id: Set(environment.cloned()),
            })
            .await;
        }
        all.insert(invites::ActiveModel {
            id: Set(new_id("inv")),
            team_id: Set(all.team.id.clone()),
            email: Set("a@b.example".into()),
            role_id: Set(crate::ROLE_ADMIN.into()),
            project_id: Set(Some(all.project.clone())),
            token_hash: Set("x".into()),
            expires_at: Set(i64::MAX),
            ..Default::default()
        })
        .await;
        all.insert(api_keys::ActiveModel {
            id: Set(new_id("key")),
            team_id: Set(all.team.id.clone()),
            user_id: Set(Some(all.boss.id.clone())),
            name: Set("ci".into()),
            token_hash: Set("y".into()),
            permissions: Set(Json(json!(["*"]))),
            project_id: Set(Some(all.project.clone())),
            ..Default::default()
        })
        .await;
        all.insert(alerts::ActiveModel {
            id: Set(new_id("alr")),
            team_id: Set(all.team.id.clone()),
            service_id: Set(Some(all.app.clone())),
            rule: Set("service_down".into()),
            state: Set(podnest_db::kinds::AlertState::Open),
            opened_at: Set(1),
            ..Default::default()
        })
        .await;

        let look = all.look().await;
        assert!(look.blockers.is_empty(), "{look:?}");
        let said = look.stays.join("\n");
        for text in [
            "agency login",
            "backup",
            "agency bucket",
            "retainer",
            "people",
            "key",
            "hook",
            "newer",
        ] {
            assert!(said.contains(text), "{text} is missing in {said}");
        }
        // Looking changes nothing.
        assert_eq!(backup_plans::Entity::find().all(db.read()).await.unwrap().len(), 1);

        all.go(all.away()).await;
        let read = db.read();
        assert!(
            sources::Entity::find()
                .all(read)
                .await
                .unwrap()
                .iter()
                .all(|row| row.connection_id.is_none())
        );
        assert_eq!(all.service(&all.app).await.settings.0, json!({ "memory_mb": 300 }));
        assert!(!all.has_setting(&export).await && !all.has_setting(&updates).await);
        assert!(backup_plans::Entity::find().all(read).await.unwrap().is_empty());
        let kept = &backups::Entity::find().all(read).await.unwrap()[0];
        assert_eq!((&kept.id, &kept.service_id, &kept.plan_id), (&backup, &None, &None));
        // Its plan does not count any more, so it gets an end.
        assert!(kept.expires_at.is_some());
        assert!(service_tags::Entity::find().all(read).await.unwrap().is_empty());
        assert!(deploy_hooks::Entity::find().all(read).await.unwrap().is_empty());
        assert!(invites::Entity::find().all(read).await.unwrap().is_empty());
        let limited = |project: &Option<String>| project.is_some();
        let keys = api_keys::Entity::find().all(read).await.unwrap();
        assert!(!keys.iter().any(|row| limited(&row.project_id)));
        let people = members::Entity::find().all(read).await.unwrap();
        assert!(!people.iter().any(|row| limited(&row.project_id) || limited(&row.environment_id)));
        assert_eq!(alerts::Entity::find().all(read).await.unwrap()[0].team_id, all.client.id);
        // Nothing in the whole version names what the old team has.
        let row = deploys::Entity::find_by_id(&version).one(read).await.unwrap().unwrap();
        assert_eq!(row.database_backup_id, None);
        assert!(!git.is_empty());
    })
    .await;
}

#[tokio::test]
async fn both_teams_have_it_in_their_history_and_the_new_one_learns_nothing_of_the_old() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.go(all.away()).await;
        let records = audit_events::Entity::find()
            .filter(audit_events::Column::TargetId.eq(&all.project))
            .order_by_asc(audit_events::Column::Sequence)
            .all(db.read())
            .await
            .unwrap();
        let of = |team: &str| {
            let rows = records.iter().filter(|row| row.team_id.as_deref() == Some(team));
            rows.map(|row| (row.action.clone(), row.actor_id.clone(), row.after.clone()))
                .collect::<Vec<_>>()
        };
        assert!(of(&all.team.id).iter().any(|row| row.0 == MoveProject::NAME));
        let new = of(&all.client.id);
        assert_eq!(new.len(), 1);
        assert_ne!(new[0].1.as_deref(), Some(&*all.boss.id));
        assert!(!format!("{new:?}").contains("agency"), "{new:?}");
    })
    .await;
}

#[tokio::test]
async fn a_taken_address_gets_a_number() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.go(CreateProject::new(&all.client.id, "Shop")).await;
        let (_, event) = all.go(all.away()).await;
        let row = projects::Entity::find_by_id(&all.project).one(db.read()).await.unwrap().unwrap();
        assert_eq!((&*row.name, &*row.slug), ("Shop", "shop-2"));
        undo(&all.cx, &all.boss, &event).await.unwrap();
        assert_eq!(all.team_of_project().await, all.team.id);
    })
    .await;
}

#[tokio::test]
async fn the_limits_of_the_new_team_hold() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.insert(limits::ActiveModel {
            id: Set(new_id("lim")),
            scope_type: Set(ScopeType::Team),
            scope_id: Set(all.client.id.clone()),
            services_max: Set(Some(1)),
            ..Default::default()
        })
        .await;
        let look = all.look().await;
        assert_eq!(look.blockers.len(), 1, "{look:?}");
        assert_eq!(all.refused(&all.boss).await.0, "conflict");
    })
    .await;
}

#[tokio::test]
async fn it_does_not_go_back_with_a_value_of_the_new_team() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let (_, event) = all.go(all.away()).await;
        all.var(ScopeType::Team, &all.client.id, "PAY_KEY", "client-pay-key").await;
        all.version(&all.app, true, &[("PAY_KEY", "client-pay-key")]).await;
        let error = undo(&all.cx, &all.boss, &event).await.err().unwrap();
        assert!(error.public_message().contains("PAY_KEY"), "{error}");
        assert_eq!(all.team_of_project().await, all.client.id);
    })
    .await;
}

#[tokio::test]
async fn a_sealed_setting_that_nobody_knows_and_a_swarm_stop_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        for (key, stops) in [
            ("site_rules", false),
            ("file", false),
            ("database_before", false),
            ("new_secret", true),
        ] {
            all.insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(format!("{key}:{}", all.app)),
                value: Set(None),
                value_sealed: Set(Some("x".to_owned().into())),
            })
            .await;
            assert_eq!(!all.look().await.blockers.is_empty(), stops, "{key}");
        }
        all.setting(format!("swarm:{}", all.app), json!({})).await;
        all.blocked("Swarm").await;
    })
    .await;
}

#[tokio::test]
async fn no_push_deploys_it_after_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let git = all.connection(&all.team.id, ConnectionKind::Git).await;
        let other = all.new_app(&all.production, "other").await;
        let public = all.new_app(&all.production, "public").await;
        let source = async |app: &str, kind, repo: &str, connection: Option<&String>| {
            all.save(async |tx| {
                sources::Entity::update_many()
                    .col_expr(sources::Column::Kind, Expr::value(kind))
                    .col_expr(sources::Column::Repo, Expr::value(repo))
                    .col_expr(sources::Column::ConnectionId, Expr::value(connection.cloned()))
                    .filter(sources::Column::ServiceId.eq(app))
                    .exec(&**tx)
                    .await
                    .unwrap();
            })
            .await;
        };
        source(&all.app, SourceKind::Github, "agency/shop", Some(&git)).await;
        source(&other, SourceKind::Git, "/srv/agency", Some(&git)).await;
        source(&public, SourceKind::Github, "agency/public", None).await;
        assert!(all.look().await.stays.join(" ").contains("\"other\""));
        all.go(all.away()).await;

        // The new team's own GitHub hears of pushes to public repositories too.
        let theirs = new_id("con");
        all.insert(connections::ActiveModel {
            id: Set(theirs.clone()),
            team_id: Set(all.client.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set("github".into()),
            name: Set("theirs".into()),
            settings_sealed: Set("x".to_owned().into()),
            status: Set("ok".into()),
        })
        .await;
        let theirs = connections::Entity::find_by_id(theirs).one(db.read()).await.unwrap();
        for repo in ["agency/shop", "agency/public"] {
            let pushed = Pushed {
                repo: repo.into(),
                branch: "main".into(),
                commit: "0123456789".into(),
                message: None,
            };
            let actor = Actor::system("git");
            let count = received(&all.cx, &actor, theirs.as_ref().unwrap(), &pushed).await;
            assert_eq!(count.unwrap(), 0, "{repo}");
        }

        // A public repository can still be read. A path on the old team's host means nothing here.
        let source = async |app: &str| {
            let row = sources::Entity::find().filter(sources::Column::ServiceId.eq(app));
            row.one(db.read()).await.unwrap().unwrap()
        };
        let shop = source(&all.app).await;
        let repo = Some("https://github.com/agency/shop".to_owned());
        assert_eq!((shop.kind, shop.repo), (SourceKind::Git, repo));
        assert_eq!(source(&other).await.repo, None);
    })
    .await;
}

#[tokio::test]
async fn a_folder_that_is_only_in_the_file_of_a_version_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let file = |more: &str| {
            let web = "services:\n  web:\n    image: nginx:1\n    volumes: [";
            format!("{web}{more}]\nvolumes:\n  data:\n")
        };
        let new = CreateCompose::new(&all.production, "wiki", Stack::new(file("data:/data")));
        let wiki = all.go(new).await.0.id;
        all.finish_jobs().await;
        // The settings say nothing of it.
        let version = async |volume: &str, live| {
            let id = all.version(&wiki, live, &[]).await;
            let content = Content { compose: file(volume).as_str().into(), ..Default::default() };
            let mut settings = StackSettings::default();
            settings.seal(&all.cx, &wiki, &content).unwrap();
            all.save(async |tx| {
                let row = deploys::ActiveModel {
                    id: Set(id.clone()),
                    settings: Set(Json(settings.to_json())),
                    ..Default::default()
                };
                row.update(&**tx).await.unwrap();
            })
            .await;
        };
        version("data:/data", true).await;
        all.free().await;
        version("/srv/data:/data", false).await;
        all.blocked("folder").await;
    })
    .await;
}

#[tokio::test]
async fn what_the_old_team_has_elsewhere_no_longer_names_it() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        // Such as a page of the old team that shows whether the app works.
        let page = new_id("pag");
        let shows = json!({ "team_id": all.team.id, "services": [{ "id": all.app }] });
        all.setting(format!("new_page:{page}"), shows).await;
        all.blocked("new_page").await;
        all.save(async |tx| {
            settings::Entity::delete_many()
                .filter(settings::Column::Key.starts_with("new_page"))
                .exec(&**tx)
                .await
                .unwrap();
        })
        .await;
        all.free().await;
    })
    .await;
}

#[tokio::test]
async fn no_backup_of_the_old_team_comes_back_into_it() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let (store, backup) = (all.store().await, new_id("bak"));
        all.insert(backups::ActiveModel {
            id: Set(backup.clone()),
            service_id: Set(Some(all.database.clone())),
            store_id: Set(store),
            state: Set(BackupState::Done),
            reason: Set(BackupReason::Manual),
            ..Default::default()
        })
        .await;
        all.save(async |tx| hold_data(tx, &all.database, &backup).await.unwrap()).await;
        all.go(all.away()).await;
        // A lost server would be filled from it.
        assert!(!all.has_setting(&format!("backups.held:{}", all.database)).await);
        // Also not by somebody who may do everything in both teams.
        for into in [None, Some(all.database.clone())] {
            let restore = RestoreData::new(&backup, false).into_service(into);
            assert!(run(&all.cx, &all.boss, restore).await.is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn deleting_backup_plans_takes_the_right_for_it() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let needs = async || {
            let tx = db.begin_write().await.unwrap();
            let needs = all.away().needs(&tx).await.unwrap();
            needs.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
        };
        assert!(!needs().await.contains(&"backups.delete".to_owned()));
        all.insert(backup_plans::ActiveModel {
            id: Set(new_id("bpl")),
            service_id: Set(Some(all.database.clone())),
            store_id: Set(all.store().await),
            schedule: Set("0 3 * * *".into()),
            time_zone: Set("UTC".into()),
            enabled: Set(true),
            ..Default::default()
        })
        .await;
        assert!(needs().await.contains(&"backups.delete".to_owned()));
    })
    .await;
}

#[tokio::test]
async fn texts_that_may_hold_values_of_the_old_team_go() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.var(ScopeType::Team, &all.team.id, "MAIL_KEY", "agency-mail-key").await;
        let old = all.version(&all.app, false, &[("MAIL_KEY", "agency-mail-key")]).await;
        all.version(&all.app, true, &[]).await;
        all.insert(build_logs::ActiveModel {
            id: Set(new_id("log")),
            deploy_id: Set(old.clone()),
            sequence: Set(1),
            at: Set(1),
            stream: Set("out".into()),
            line: Set("agency-mail-key".into()),
        })
        .await;
        let cron = new_id("crn");
        all.insert(crons::ActiveModel {
            id: Set(cron.clone()),
            service_id: Set(Some(all.app.clone())),
            name: Set("clean".into()),
            schedule: Set("0 3 * * *".into()),
            time_zone: Set("UTC".into()),
            command: Set("env".into()),
            run_if_missed: Set(false),
            enabled: Set(true),
            overlap: Set(false),
            limit_minutes: Set(1),
            ..Default::default()
        })
        .await;
        all.insert(cron_runs::ActiveModel {
            id: Set(new_id("run")),
            cron_id: Set(cron),
            reason: Set(CronReason::Schedule),
            state: Set(CronState::Done),
            due_at: Set(1),
            finished_at: Set(Some(1)),
            output: Set(Some("agency-mail-key".into())),
            ..Default::default()
        })
        .await;
        // The images and volumes may hold it as well, and nobody can look for it there.
        let look = all.look().await;
        assert!(look.warnings.iter().any(|one| one.contains("MAIL_KEY")), "{look:?}");
        all.save(async |tx| forget_version(tx, &old).await.unwrap()).await;
        all.go(all.away()).await;
        assert!(build_logs::Entity::find().all(db.read()).await.unwrap().is_empty());
        let runs = cron_runs::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(runs.iter().map(|run| &run.output).collect::<Vec<_>>(), [&None]);
    })
    .await;
}

#[tokio::test]
async fn a_value_that_uses_others_is_its_own_if_they_are() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let typed = "http://${{HOST}}";
        let scope = ScopeType::Service;
        all.go(CreateEnvVar::new(scope, &all.app, "URL", typed.into())).await;
        all.go(CreateEnvVar::new(scope, &all.app, "HOST", "own-host".into())).await;
        for (host, stops) in [("own-host", None), ("host-of-the-agency", Some("HOST"))] {
            let id = all.version(&all.app, true, &[("HOST", host), ("URL", typed)]).await;
            let row = deploys::Entity::find_by_id(&id).one(db.read()).await.unwrap().unwrap();
            let mut env = open_env(&all.cx, &row).unwrap();
            env.get_mut("URL").unwrap().template = Some(typed.into());
            fill_others(&mut env).unwrap();
            assert_eq!(env["URL"].value.expose(), format!("http://{host}"));
            all.save(async |tx| {
                let mut row = row.into_active_model();
                row.env_sealed = Set(Some(seal_env(&all.cx, &id, &env).unwrap()));
                row.update(&**tx).await.unwrap();
            })
            .await;
            let blockers = all.look().await.blockers.join(" ");
            match stops {
                None => assert_eq!(blockers, ""),
                Some(name) => {
                    assert!(blockers.contains(&format!("own: {name}. Give")), "{blockers}");
                }
            }
        }
    })
    .await;
}

#[tokio::test]
async fn the_address_of_a_database_that_comes_along_is_its_own() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        for (database, stops) in [(all.database.clone(), false), (new_id("svc"), true)] {
            let id = all.version(&all.app, true, &[]).await;
            let from = FromDatabase { database_id: database, part: DatabasePart::Url };
            let value = EnvValue {
                value: "postgres://db:some-password@db/db".into(),
                build_time: false,
                secret: true,
                store: None,
                database: Some(from),
                template: None,
            };
            let env = DeployEnv::from([("DATABASE_URL".to_owned(), value)]);
            all.save(async |tx| {
                let row = deploys::ActiveModel {
                    id: Set(id.clone()),
                    env_sealed: Set(Some(seal_env(&all.cx, &id, &env).unwrap())),
                    ..Default::default()
                };
                row.update(&**tx).await.unwrap();
            })
            .await;
            assert_eq!(!all.look().await.blockers.is_empty(), stops);
        }
    })
    .await;
}

#[tokio::test]
async fn the_new_team_is_asked_what_making_each_part_there_takes() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let cron = |service: &str| crons::ActiveModel {
            id: Set(new_id("cron")),
            service_id: Set(Some(service.to_owned())),
            name: Set("nightly".into()),
            schedule: Set("0 3 * * *".into()),
            time_zone: Set("UTC".into()),
            command: Set("true".into()),
            enabled: Set(true),
            run_if_missed: Set(false),
            overlap: Set(false),
            limit_minutes: Set(60),
            ..Default::default()
        };
        // A role in the new team that may do everything that this project takes, but one.
        let without = async |missing: &str| {
            let tx = db.begin_write().await.unwrap();
            let needs = all.away().needs(&tx).await.unwrap();
            drop(tx);
            let names = needs.into_iter().filter(|(_, target)| target.team_id == all.client.id);
            let names: Vec<_> = names.map(|(name, _)| name).collect();
            assert_eq!(names.iter().any(|one| one == missing), !missing.is_empty(), "{missing}");
            let id = new_id("role");
            all.insert(roles::ActiveModel {
                id: Set(id.clone()),
                team_id: Set(Some(all.client.id.clone())),
                name: Set(id.clone()),
                permissions: Set(Json(json!(
                    names.iter().filter(|one| *one != missing).collect::<Vec<_>>()
                ))),
                built_in: Set(false),
            })
            .await;
            all.join(&all.client.id, &id).await;
        };
        without("").await;
        all.free().await;

        all.insert(domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(all.app.clone()),
            host: Set("shop.example.com".into()),
            path: Set("/".into()),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set("active".into()),
            ..Default::default()
        })
        .await;
        all.insert(volumes::ActiveModel {
            id: Set(new_id("vol")),
            service_id: Set(all.app.clone()),
            name: Set("files".into()),
            mount_path: Set("/data".into()),
            kind: Set(VolumeKind::Volume),
            ..Default::default()
        })
        .await;
        all.insert(cron(&all.app)).await;
        all.insert(cron(&all.database)).await;
        for missing in ["domains.create", "volumes.create", "services.update", "databases.update"] {
            without(missing).await;
            assert_eq!(all.refused(&all.boss).await.0, "forbidden", "{missing}");
            let prepare =
                PrepareMove { project_id: all.project.clone(), team_id: all.client.id.clone() };
            let refused = run(&all.cx, &all.boss, prepare).await.err().unwrap();
            assert_eq!(refused.code(), "forbidden", "{missing}");
        }
        without("").await;
        all.free().await;
    })
    .await;
}

#[tokio::test]
async fn a_star_with_a_certificate_through_the_old_team_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let domain = new_id("dom");
        all.insert(domains::ActiveModel {
            id: Set(domain.clone()),
            service_id: Set(all.app.clone()),
            host: Set("*.shop.example.com".into()),
            path: Set("/".into()),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set("active".into()),
            ..Default::default()
        })
        .await;
        all.free().await;
        let account = all.connection(&all.team.id, ConnectionKind::Dns).await;
        let chosen = json!({ "team_id": all.team.id, "account": { "connection_id": account } });
        all.setting(format!("domain_star:{domain}"), chosen).await;
        all.setting(format!("domain_star_state:{domain}"), json!({})).await;
        all.blocked("through a DNS account of this team").await;
        assert_eq!(all.look().await.blockers.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn what_waits_for_a_deploy_names_nothing_of_the_old_team() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let images = all.connection(&all.team.id, ConnectionKind::Registry).await;
        let settings = json!({ "memory_mb": 300, "registries": [images] });
        all.edit_service(&all.app, |row| row.settings = Set(Json(settings))).await;
        let live = all.go(CreateDeploy::new(&all.app, None)).await.0.id;
        all.save(async |tx| {
            let row = deploys::ActiveModel {
                id: Set(live.clone()),
                state: Set(DeployState::Ready),
                ..Default::default()
            };
            row.update(&**tx).await.unwrap();
        })
        .await;
        all.edit_service(&all.app, |row| row.live_deploy_id = Set(Some(live.clone()))).await;
        all.finish_jobs().await;
        // The app waits for the tests of a commit, and would go on by itself.
        let waits = format!("deploy_waits_now:{}", all.app);
        all.setting(waits.clone(), json!({ "commit": "abc" })).await;
        let note = format!("asked_with:{live}:{}", all.app);
        assert!(all.has_setting(&note).await);

        all.free().await;
        all.go(all.away()).await;
        assert!(!all.has_setting(&note).await && !all.has_setting(&waits).await);
        let found = Service::find(db.read(), &all.app).await.unwrap();
        let waiting = pending_changes::find(&all.cx, db.read(), &found).await.unwrap();
        assert!(!format!("{waiting:?}").contains(&images), "{waiting:?}");
    })
    .await;
}

#[tokio::test]
async fn a_sealed_text_in_a_plain_setting_stops_the_move() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let sealed = all.cx.secrets.seal(b"nobody knows", "settings:new_thing").unwrap();
        all.setting(format!("new_thing:dep_1:{}", all.app), json!(sealed)).await;
        all.blocked("is secret").await;
    })
    .await;
}

#[tokio::test]
async fn older_logs_of_the_old_team_are_gone() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        for (service, clears) in [(&all.app, 2), (&all.database, 0)] {
            let keep = json!({ "on": true, "days": 7, "since": 5, "clears": clears });
            all.setting(format!("old_logs:{service}"), keep).await;
        }
        all.free().await;
        let look = all.look().await;
        assert!(look.stays.iter().any(|one| one.contains("older logs")), "{look:?}");
        all.go(all.away()).await;
        for (service, clears) in [(&all.app, 3), (&all.database, 1)] {
            let keep = old_logs::of(db.read(), service).await.unwrap().unwrap();
            assert_eq!((keep.on, keep.clears, keep.since), (true, clears, all.cx.clock.now_ms()));
        }
        // `engine` deletes the files.
        let waiting = jobs::Entity::find().all(db.read()).await.unwrap();
        let clear = waiting.iter().filter(|job| job.payload.0["handler"] == old_logs::CLEAR);
        let mut ids: Vec<_> = clear.map(|job| job.payload.0["service_id"].clone()).collect();
        ids.sort_by_key(ToString::to_string);
        let mut own = [json!(all.app), json!(all.database)];
        own.sort_by_key(ToString::to_string);
        assert_eq!(ids, own);
    })
    .await;
}

#[tokio::test]
async fn a_service_made_from_a_template_of_the_old_team_forgets_it() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let content = TeamTemplateContent {
            name: "Agency stack".into(),
            compose: "services:\n  web:\n    image: nginx:1\n".into(),
            ..Default::default()
        };
        let template = all.go(CreateTeamTemplate::new(&all.team.id, content)).await.0.id;
        let install = InstallTemplate::new(&all.cx, &template, &all.production, "stack");
        let stack = all.go(install).await.0.id;
        all.finish_jobs().await;
        // Nothing of it runs yet, so no deploy is going on.
        all.save(async |tx| {
            let rows = deploys::Entity::update_many()
                .col_expr(deploys::Column::State, Expr::value(DeployState::Ready))
                .filter(deploys::Column::ServiceId.eq(&stack));
            rows.exec(&**tx).await.unwrap();
        })
        .await;

        all.free().await;
        let look = all.look().await;
        assert!(look.stays.iter().any(|one| one.contains("template of this team")), "{look:?}");
        all.go(all.away()).await;
        assert!(!all.service(&stack).await.settings.0.to_string().contains(&template));
        let update = UpdateTemplateService::new(&all.cx, &stack);
        let refused = run(&all.cx, &all.boss, update).await.err().unwrap();
        assert!(refused.public_message().contains("no updates"), "{refused}");
    })
    .await;
}

#[tokio::test]
async fn a_team_that_requires_codes_takes_nothing_from_somebody_without_them() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.free().await;
        for (team, other) in [(&all.client.id, &all.team.id), (&all.team.id, &all.client.id)] {
            all.setting(format!("two_factor.required:{team}"), json!(true)).await;
            let prepare =
                PrepareMove { project_id: all.project.clone(), team_id: all.client.id.clone() };
            assert_eq!(run(&all.cx, &all.boss, prepare).await.err().unwrap().code(), "not_found");
            assert_eq!(all.refused(&all.boss).await.0, "not_found", "{team} {other}");
            assert!(look(&all.cx, &all.boss, &all.away()).await.is_err());
            all.save(async |tx| {
                settings::Entity::delete_many()
                    .filter(settings::Column::Key.starts_with("two_factor.required:"))
                    .exec(&**tx)
                    .await
                    .unwrap();
            })
            .await;
        }
        all.go(all.away()).await;
    })
    .await;
}

#[tokio::test]
async fn commands_of_the_old_team_end_first_and_are_forgotten() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.free().await;
        let run = |id: &str, state| command_runs::ActiveModel {
            id: Set(id.into()),
            service_id: Set(all.app.clone()),
            command: Set("psql postgres://agency:agency-password@db".into()),
            limit_minutes: Set(5),
            state: Set(state),
            created_at: Set(1),
            output: Set(Some("agency customers".into())),
            ..Default::default()
        };
        all.insert(run("cmd_old", CommandState::Done)).await;
        // Its container has the env vars of the old team, and goes on for up to a day.
        for (id, state) in [
            ("cmd_1", CommandState::Waiting),
            ("cmd_2", CommandState::Running),
            ("cmd_3", CommandState::Stopping),
        ] {
            all.insert(run(id, state)).await;
            all.blocked("still going on").await;
            all.save(async |tx| {
                command_runs::Entity::delete_by_id(id).exec(&**tx).await.unwrap();
            })
            .await;
        }
        let look = all.look().await;
        assert!(look.stays.iter().any(|one| one.contains("list of commands")), "{look:?}");
        all.go(all.away()).await;
        assert!(command_runs::Entity::find().one(db.read()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn what_podnest_saw_is_forgotten_and_what_a_person_chose_goes_along() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.free().await;
        // Found when it was still on a server that only the old team has.
        let holes = json!({ "at": 1, "server_id": "srv_agency", "app": {}, "told": ["CVE-1"] });
        all.setting(format!("hole_watch_app:{}", all.app), holes).await;
        let sleep = json!({ "after_minutes": 30, "since_ms": 5 });
        all.setting(format!("app_sleep:{}", all.app), sleep).await;
        all.setting(format!("app_asleep:{}", all.app), json!(true)).await;
        for key in ["self_heal", "self_heal_seen", "autoscale", "image_seen", "git_polls_looked"] {
            all.setting(format!("{key}:{}", all.app), json!({})).await;
        }
        all.setting(format!("git_polls:{}", all.app), json!(15)).await;
        all.setting(format!("deploy_keys:{}", all.app), json!({ "sealed": "v1:x" })).await;
        let stays = all.look().await.stays;
        assert!(stays.iter().any(|one| one.contains("deploy keys")), "{stays:?}");
        all.go(all.away()).await;
        for (key, stays) in [
            ("hole_watch_app", false),
            ("image_seen", false),
            ("git_polls_looked", false),
            ("deploy_keys", false),
            ("git_polls", true),
            ("self_heal", true),
            ("self_heal_seen", true),
            ("autoscale", true),
        ] {
            assert_eq!(all.has_setting(&format!("{key}:{}", all.app)).await, stays, "{key}");
        }
        assert_eq!(app_sleep::of(db.read(), &all.app).await.unwrap().unwrap().after_minutes, 30);
        assert!(app_sleep::is_asleep(db.read(), &all.app).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn choices_for_an_app_take_their_right_in_the_new_team() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        let takes = async || {
            let tx = db.begin_write().await.unwrap();
            let needs = all.away().needs(&tx).await.unwrap();
            needs
                .iter()
                .any(|(name, place)| name == "services.update" && place.team_id == all.client.id)
        };
        assert!(!takes().await);
        for name in [
            "site_rules",
            "app_sleep",
            "self_heal",
            "deploy_times",
            "git_polls",
            "versions_kept",
            "note",
            "icon",
        ] {
            let key = format!("{name}:{}", all.app);
            all.setting(key.clone(), json!({})).await;
            assert!(takes().await, "{name}");
            let warns = all.look().await.warnings.iter().any(|one| one.contains("notes on"));
            assert_eq!(warns, name == "note");
            all.save(async |tx| {
                let row = settings::Entity::delete_many().filter(settings::Column::Key.eq(key));
                row.exec(&**tx).await.unwrap();
            })
            .await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_planned_deploy_never_starts_in_the_new_team() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.free().await;
        let at = all.cx.clock.now_ms() + 3_600_000;
        all.go(PlanDeploy::new(&all.app, at, None, &all.boss)).await;
        all.blocked("waits for its time").await;
        all.go(UnplanDeploy { service_id: all.app.clone() }).await;
        all.free().await;

        // One that could not start is only a note about the old team by now.
        all.go(PlanDeploy::new(&all.app, at, None, &all.boss)).await;
        let mut plan = planned(db.read(), &all.app).await.unwrap().unwrap();
        plan.error = Some("Podnest was off at that time.".into());
        all.go(UnplanDeploy { service_id: all.app.clone() }).await;
        all.setting(format!("deploy_plan:{}", all.app), json!(plan)).await;
        all.free().await;
        all.go(all.away()).await;
        assert!(planned(db.read(), &all.app).await.unwrap().is_none());
    })
    .await;
}

/// Somebody in both teams could open the old team's code for the new one.
#[tokio::test]
async fn a_removed_deploy_key_does_not_come_back_in_another_team() {
    both(|db| async move {
        let all = Agency::new(db.clone()).await;
        all.over_ssh().await;
        let service_id = || all.app.clone();
        all.go(CreateDeployKey { service_id: service_id() }).await;
        let (_, removed) = all.go(DeleteDeployKey { service_id: service_id() }).await;
        all.go(all.away()).await;

        let error = undo(&all.cx, &all.boss, &removed).await.err().unwrap();
        assert!(error.public_message().contains("another team"), "{error:?}");
        assert!(deploy_keys::of(db.read(), &all.app).await.unwrap().is_none());

        // Back in its own team, it is its own again.
        let back = MoveProject { project_id: all.project.clone(), team_id: all.team.id.clone() };
        all.go(back).await;
        undo(&all.cx, &all.boss, &removed).await.unwrap();
        assert!(deploy_keys::of(db.read(), &all.app).await.unwrap().is_some());
    })
    .await;
}
