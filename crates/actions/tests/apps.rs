//! Environments, services, env vars and deploys.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
};

use podnest_actions::{
    Action, Actor, ActorKind, Cx, Outcome, approve,
    areas::{
        deploys::{self, CancelDeploy, CreateDeploy, ResumeDeploys, Rollback},
        env_vars::{ChangeEnvVar, CreateEnvVar, DeleteEnvVar},
        environments::{CreateEnvironment, DeleteEnvironment, RestoreEnvironment},
        projects::{CreateProject, DeleteProject, RestoreProject},
        services::{ChangeService, CreateService, DeleteService, RestoreService, SourceSpec},
        settings::ChangeSettings,
    },
    run,
    testing::Team,
    undo,
};
use podnest_core::{Clock, Secret};
use podnest_db::{
    Db,
    entities::*,
    kinds::{
        ConnectionKind, DeployState, DeployTrigger, JobState, ScopeType, ServiceKind, SourceKind,
    },
    queue::{self, JobKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    testing::both,
};
use serde_json::{Value, json};

fn plan<T>(outcome: Outcome<T>) -> Option<String> {
    match outcome {
        Outcome::Waiting { plan_id, .. } => Some(plan_id),
        Outcome::Done { .. } => None,
    }
}

fn start_with(id: &str, command: &str) -> ChangeService {
    let mut change = ChangeService::new(id);
    change.settings.insert("start_command".into(), json!(command));
    change
}

fn new_value(id: &str, value: &str) -> ChangeEnvVar {
    let mut change = ChangeEnvVar::new(id);
    change.value = Some(value.into());
    change
}

struct Shop {
    db: Db,
    cx: Cx,
    team: Team,
    project: String,
    environment: String,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db.clone()).await;
        let new = CreateProject::new(&team.id, "Shop");
        let project = done(run(&cx, &team.owner, new).await.unwrap()).0.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&*project))
            .one(db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        Self { db, cx, team, project, environment }
    }

    async fn go<A: Action>(&self, action: A) -> (A::Output, String) {
        done(run(&self.cx, &self.team.owner, action).await.unwrap())
    }

    async fn refused<A: Action>(&self, action: A) -> (&'static str, String) {
        let error = run(&self.cx, &self.team.owner, action).await.err().expect("it was done");
        (error.code(), error.public_message())
    }

    async fn undo(&self, event: &str) {
        undo(&self.cx, &self.team.owner, event).await.unwrap();
    }

    /// Asks as an AI and returns the plan that waits, or `None` if it was done at once.
    async fn ai<A: Action>(&self, action: A) -> Option<String> {
        plan(run(&self.cx, &self.mcp(), action).await.unwrap())
    }

    fn mcp(&self) -> Actor {
        Actor { kind: ActorKind::Mcp, ..self.team.key.clone() }
    }

    fn new_app(&self, name: &str) -> CreateService {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, name);
        new.source = Some(git("https://git.example/shop.git"));
        new
    }

    async fn app(&self, name: &str) -> String {
        self.go(self.new_app(name)).await.0.id
    }

    async fn service(&self, id: &str) -> services::Model {
        services::Entity::find_by_id(id).one(self.db.read()).await.unwrap().unwrap()
    }

    async fn deploy(&self, id: &str) -> podnest_db::entities::deploys::Model {
        podnest_db::entities::deploys::Entity::find_by_id(id)
            .one(self.db.read())
            .await
            .unwrap()
            .unwrap()
    }

    async fn jobs(&self) -> Vec<(JobState, Value)> {
        let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id).all(self.db.read()).await;
        jobs.unwrap().into_iter().map(|job| (job.state, job.payload.0)).collect()
    }

    async fn set_state(&self, deploy: &str, state: DeployState) {
        let mut row = self.deploy(deploy).await.into_active_model();
        row.state = Set(state);
        let tx = self.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn var(&self, scope: (ScopeType, &str), name: &str, value: &str) -> String {
        let new = CreateEnvVar::new(scope.0, scope.1, name, Secret::from(value));
        self.go(new).await.0.id
    }
}

fn done<T>(outcome: Outcome<T>) -> (T, String) {
    match outcome {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn git(repo: &str) -> SourceSpec {
    SourceSpec { repo: Some(repo.into()), ..SourceSpec::of(SourceKind::Git) }
}

#[tokio::test]
async fn services_get_different_addresses_on_the_whole_install() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let first = shop.app("My Shop").await;
        let second = shop.app("My Shop").await;
        assert_eq!(shop.service(&first).await.slug, "my-shop");
        assert_eq!(shop.service(&second).await.slug, "my-shop-2");
        // The address of a deploy is `<app>-<10 characters>`, so no app may take that.
        let deploy = shop.go(CreateDeploy::new(&first, None)).await.0.id;
        let taken = format!("my-shop-{}", shop.deploy(&deploy).await.url_id);
        let third = shop.app(&taken).await;
        assert_eq!(shop.service(&third).await.slug, format!("{taken}-2"));
    })
    .await;
}

#[tokio::test]
async fn a_service_is_changed_and_changed_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.app("Web").await;
        let mut edit = ChangeService::new(&id);
        edit.name = Some("Site".into());
        edit.settings = BTreeMap::from([("port".to_owned(), json!(3000))]);
        edit.source = Some(git("https://git.example/other.git"));
        let (_, event) = shop.go(edit).await;
        let service = shop.service(&id).await;
        assert_eq!((&*service.name, &*service.slug), ("Site", "web"));
        assert_eq!(service.settings.0, json!({ "port": 3000 }));

        shop.undo(&event).await;
        let service = shop.service(&id).await;
        assert_eq!((&*service.name, service.settings.0), ("Web", json!({})));
        let source = sources::Entity::find().one(shop.db.read()).await.unwrap().unwrap();
        assert_eq!(source.repo.as_deref(), Some("https://git.example/shop.git"));
    })
    .await;
}

#[tokio::test]
async fn wrong_settings_and_sources_are_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.app("Web").await;
        for (name, value) in [
            ("prot", json!(3000)),
            ("port", json!(0)),
            ("port", json!("3000")),
            ("health_path", json!("health")),
            ("before_live_command", json!(" ")),
            ("before_live_minutes", json!(0)),
            ("before_live_minutes", json!(1441)),
            ("after_live_command", json!(" ")),
            ("patch", json!("\n")),
            ("patch", json!("+".repeat(65 * 1024))),
            ("memory_mb", json!(1)),
            ("build", json!({ "method": "magic" })),
        ] {
            let mut edit = ChangeService::new(&id);
            edit.settings = BTreeMap::from([(name.to_owned(), value.clone())]);
            let (code, message) = shop.refused(edit).await;
            assert_eq!(code, "invalid", "{name}: {value}");
            assert!(message.contains(name), "{message}");
        }
        let github = |repo: &str| SourceSpec {
            repo: Some(repo.into()),
            ..SourceSpec::of(SourceKind::Github)
        };
        let folder = |root_dir: &str| SourceSpec {
            root_dir: root_dir.into(),
            ..git("https://git.example/shop.git")
        };
        let branch = SourceSpec {
            branch: Some("--upload-pack=x".into()),
            ..git("https://git.example/shop.git")
        };
        let watch = |place: &str| SourceSpec {
            watch_paths: vec![place.into()],
            ..git("https://git.example/shop.git")
        };
        for source in [
            git("file:///etc"),
            git("ext::sh -c id"),
            git("--upload-pack=x"),
            git("https://user:token@git.example/shop.git"),
            git("ssh://git:token@git.example/shop.git"),
            git("ssh://git:p@ss@git.example:22/shop.git"),
            git("ssh://git:pass@git.example:team/shop.git"),
            git("ssh://git:pa#ss@git.example/shop.git"),
            git("ssh://git:pa/ss@git.example/shop.git"),
            git("https://user:pa/ss@git.example/shop.git"),
            github("only-a-name"),
            folder("../other"),
            folder("/etc"),
            watch("../other"),
            watch("!../other"),
            branch,
            SourceSpec::of(SourceKind::Image),
        ] {
            let mut edit = ChangeService::new(&id);
            edit.source = Some(source.clone());
            assert_eq!(shop.refused(edit).await.0, "invalid", "{source:?}");
        }
        for repo in
            ["ssh://git@git.example:22/shop@2.git", "https://git.example:8443/@acme/shop.git"]
        {
            let mut edit = ChangeService::new(&id);
            edit.source = Some(git(repo));
            shop.go(edit).await;
        }
        for place in ["/www", "!www/notes", "apps/*/src"] {
            let mut edit = ChangeService::new(&id);
            edit.source = Some(watch(place));
            shop.go(edit).await;
        }
    })
    .await;
}

#[tokio::test]
async fn nothing_of_another_team_can_be_used() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let other = Team::add(&shop.cx, "other").await;
        let tx = db.begin_write().await.unwrap();
        connections::Entity::insert(connections::ActiveModel {
            id: Set("con_other".into()),
            team_id: Set(other.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set("github".into()),
            name: Set("theirs".into()),
            settings_sealed: Set("x".to_owned().into()),
            status: Set("ok".into()),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let mut new = shop.new_app("Web");
        new.source = Some(SourceSpec {
            repo: Some("them/secret".into()),
            connection_id: Some("con_other".into()),
            ..SourceSpec::of(SourceKind::Github)
        });
        assert_eq!(shop.refused(new).await.0, "not_found");
        let mut new = shop.new_app("Web");
        new.server_id = "srv_none".into();
        assert_eq!(shop.refused(new).await.0, "not_found");
        let error = run(&shop.cx, &other.owner, shop.new_app("Mine")).await.err().unwrap();
        assert_eq!(error.code(), "not_found");
    })
    .await;
}

#[tokio::test]
async fn what_went_into_the_bin_together_comes_back_together() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = CreateEnvironment::new(&shop.project, "staging");
        let staging = shop.go(new).await.0.id;
        let mut app = shop.new_app("Web");
        app.environment_id = staging.clone();
        let web = shop.go(app).await.0.id;
        let mut app = shop.new_app("Old");
        app.environment_id = staging.clone();
        let old = shop.go(app).await.0.id;
        shop.go(DeleteService { id: old.clone() }).await;
        shop.team.clock.advance(std::time::Duration::from_millis(5));

        shop.go(DeleteEnvironment { id: staging.clone() }).await;
        assert!(shop.service(&web).await.deleted_at.is_some());
        let (code, _) = shop.refused(RestoreService { id: web.clone() }).await;
        assert_eq!(code, "conflict", "its environment is still in the bin");
        shop.go(RestoreEnvironment { id: staging.clone() }).await;
        assert!(shop.service(&web).await.deleted_at.is_none());
        assert!(shop.service(&old).await.deleted_at.is_some());
        shop.go(RestoreService { id: old.clone() }).await;
        assert!(shop.service(&old).await.deleted_at.is_none());

        shop.go(DeleteProject { id: shop.project.clone() }).await;
        assert_eq!(shop.refused(RestoreEnvironment { id: staging }).await.0, "conflict");
    })
    .await;
}

/// The time moves while a project goes into the bin.
struct Ticking(AtomicI64);

impl Clock for Ticking {
    fn now_ms(&self) -> i64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
}

#[tokio::test]
async fn a_project_comes_back_with_everything_in_it() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let web = shop.app("Web").await;
        shop.cx.clock = Arc::new(Ticking(AtomicI64::new(shop.cx.clock.now_ms())));
        shop.go(DeleteProject { id: shop.project.clone() }).await;
        assert!(shop.service(&web).await.deleted_at.is_some());
        shop.go(RestoreProject { id: shop.project.clone() }).await;
        assert!(shop.service(&web).await.deleted_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn production_stays_and_names_are_used_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let delete = DeleteEnvironment { id: shop.environment.clone() };
        assert_eq!(shop.refused(delete).await.0, "conflict");
        let again = CreateEnvironment::new(&shop.project, "Production");
        assert_eq!(shop.refused(again).await.0, "conflict");
    })
    .await;
}

#[tokio::test]
async fn env_values_are_sealed_and_never_recorded() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let id = shop.var((ScopeType::Service, &app), "KEY", "hunter2").await;
        let mut edit = ChangeEnvVar::new(&id);
        edit.value = Some(Secret::from("hunter3"));
        let (_, changed) = shop.go(edit).await;
        shop.undo(&changed).await;
        let (_, deleted) = shop.go(DeleteEnvVar { id: id.clone() }).await;
        shop.undo(&deleted).await;

        let var = env_vars::Entity::find_by_id(&id).one(shop.db.read()).await.unwrap().unwrap();
        let place = format!("env_vars:{id}");
        assert_eq!(shop.cx.secrets.open(var.value_sealed.as_str(), &place).unwrap(), b"hunter2");
        let events = audit_events::Entity::find().all(shop.db.read()).await.unwrap();
        assert!(!format!("{events:?}").contains("hunter"));
    })
    .await;
}

#[tokio::test]
async fn undo_of_a_value_notices_a_newer_value() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let id = shop.var((ScopeType::Service, &app), "KEY", "one").await;
        let change = |value: &str| {
            let mut edit = ChangeEnvVar::new(&id);
            edit.value = Some(Secret::from(value));
            edit
        };
        let (_, event) = shop.go(change("two")).await;
        shop.go(change("three")).await;
        let error = undo(&shop.cx, &shop.team.owner, &event).await.err().unwrap();
        assert_eq!(error.code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_secret_value_cannot_be_made_visible() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let id = shop.var((ScopeType::Service, &app), "KEY", "hunter2").await;
        let mut edit = ChangeEnvVar::new(&id);
        edit.secret = Some(false);
        assert_eq!(shop.refused(edit).await.0, "invalid");
        let mut edit = ChangeEnvVar::new(&id);
        edit.secret = Some(false);
        edit.value = Some(Secret::from("public"));
        let (_, event) = shop.go(edit).await;
        // Going back makes it secret again, with the old value.
        shop.undo(&event).await;
        let var = env_vars::Entity::find_by_id(&id).one(shop.db.read()).await.unwrap().unwrap();
        assert!(var.secret);
        let events = audit_events::Entity::find().all(shop.db.read()).await.unwrap();
        assert!(!format!("{events:?}").contains("hunter2"));
    })
    .await;
}

#[tokio::test]
async fn env_names_are_checked() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        shop.var((ScopeType::Service, &app), "KEY", "").await;
        let new = |name: &str, value: &str| {
            CreateEnvVar::new(ScopeType::Service, &app, name, Secret::from(value))
        };
        assert_eq!(shop.refused(new("KEY", "x")).await.0, "conflict");
        for name in ["", "1A", "A B", "A=B", "A\nB", "É"] {
            assert_eq!(shop.refused(new(name, "x")).await.0, "invalid", "{name:?}");
        }
        assert_eq!(shop.refused(new("NUL", "a\0b")).await.0, "invalid");
        assert_eq!(shop.refused(new("LONG", &"x".repeat(100 * 1024))).await.0, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_deploy_keeps_the_values_of_its_time() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let tricky = "a=b \"c\" $d\nünï";
        shop.var((ScopeType::Team, &shop.team.id), "WHERE", "team").await;
        shop.var((ScopeType::Project, &shop.project), "WHERE", "project").await;
        shop.var((ScopeType::Environment, &shop.environment), "WHERE", "environment").await;
        let own = shop.var((ScopeType::Service, &app), "WHERE", "service").await;
        shop.var((ScopeType::Team, &shop.team.id), "ONLY_TEAM", tricky).await;
        let first = shop.go(CreateDeploy::new(&app, None)).await.0.id;
        shop.go(DeleteEnvVar { id: own }).await;
        let second = shop.go(CreateDeploy::new(&app, None)).await.0.id;

        let db = shop.cx.db.read();
        assert!(!deploys::is_without_cache(db, &shop.deploy(&second).await).await.unwrap());
        let mut fresh = CreateDeploy::new(&app, None);
        fresh.no_cache = true;
        let fresh = shop.go(fresh).await.0.id;
        assert!(deploys::is_without_cache(db, &shop.deploy(&fresh).await).await.unwrap());
        // The newer deploy ends the job of this one, as a wait for a build server does.
        shop.go(CreateDeploy::new(&app, None)).await;
        assert!(deploys::is_without_cache(db, &shop.deploy(&fresh).await).await.unwrap());

        let env = deploys::open_env(&shop.cx, &shop.deploy(&first).await).unwrap();
        assert_eq!(env["WHERE"].value.expose(), "service");
        assert_eq!(env["ONLY_TEAM"].value.expose(), tricky);
        let env = deploys::open_env(&shop.cx, &shop.deploy(&second).await).unwrap();
        assert_eq!(env["WHERE"].value.expose(), "environment");
    })
    .await;
}

#[tokio::test]
async fn a_newer_deploy_cancels_the_ones_that_wait() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let other = shop.app("Other").await;
        let first = shop.go(CreateDeploy::new(&app, None)).await.0.id;
        let (clock, server) = (&*shop.cx.clock, shop.service(&app).await.server_id);
        let job = queue::claim(&shop.db, clock, "worker", &server, JobKind::Deploy, 1).await;
        assert!(job.unwrap().is_some());
        shop.set_state(&first, DeployState::Building).await;
        let elsewhere = shop.go(CreateDeploy::new(&other, None)).await.0.id;
        let second = shop.go(CreateDeploy::new(&app, None)).await.0.id;
        let third = shop.go(CreateDeploy::new(&app, None)).await.0.id;

        let state = async |id: &str| shop.deploy(id).await.state;
        assert_eq!(state(&elsewhere).await, DeployState::Queued);
        assert_eq!(state(&first).await, DeployState::Building);
        assert_eq!(state(&second).await, DeployState::Canceled);
        let third = shop.deploy(&third).await;
        assert_eq!((third.state, third.number), (DeployState::Queued, 3));
        assert_eq!(third.trigger, DeployTrigger::Manual);
        let jobs = shop.jobs().await;
        let last = jobs.last().unwrap();
        assert_eq!(
            last,
            &(JobState::Waiting, json!({ "handler": "deploy", "deploy_id": third.id }))
        );
    })
    .await;
}

#[tokio::test]
async fn a_deploy_can_be_stopped_until_it_is_over() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let id = shop.go(CreateDeploy::new(&app, None)).await.0.id;
        shop.go(CancelDeploy { id: id.clone() }).await;
        assert_eq!(shop.deploy(&id).await.state, DeployState::Canceled);
        assert_eq!(shop.jobs().await[0].0, JobState::Canceled);
        assert_eq!(shop.refused(CancelDeploy { id }).await.0, "conflict");
    })
    .await;
}

#[tokio::test]
async fn going_back_pauses_new_deploys_until_someone_resumes() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let old = shop.go(CreateDeploy::new(&app, None)).await.0.id;
        let back = || Rollback { deploy_id: old.clone() };
        assert_eq!(shop.refused(back()).await.0, "conflict", "it is not ready");
        shop.set_state(&old, DeployState::Ready).await;
        shop.go(back()).await;
        assert!(shop.service(&app).await.auto_deploy_paused_at.is_some());
        let last = shop.jobs().await.pop().unwrap();
        assert_eq!(last.1, json!({ "handler": "rollback", "deploy_id": old }));

        let new = shop.go(CreateDeploy::new(&app, None)).await.0.id;
        shop.set_state(&new, DeployState::Ready).await;
        // Resuming alone is enough: the next deploy, which an AI may start, would go live.
        for publish_newest in [true, false] {
            let resume = ResumeDeploys { service_id: app.clone(), publish_newest };
            shop.ai(resume).await.expect("a person went back, so a person has to resume");
        }
        shop.go(ResumeDeploys { service_id: app.clone(), publish_newest: true }).await;
        assert!(shop.service(&app).await.auto_deploy_paused_at.is_none());
        let last = shop.jobs().await.pop().unwrap();
        assert_eq!(last.1, json!({ "handler": "switch", "deploy_id": new }));
        let again = ResumeDeploys { service_id: app, publish_newest: false };
        assert_eq!(shop.refused(again).await.0, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_service_without_code_cannot_be_deployed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let database = CreateService::new(&shop.environment, ServiceKind::Database, "db");
        assert_eq!(shop.refused(database).await.0, "not_built_yet");
        let mut new = shop.new_app("Web");
        new.source = None;
        let app = shop.go(new).await.0.id;
        assert_eq!(shop.refused(CreateDeploy::new(&app, None)).await.0, "conflict");
        let app = shop.app("Other").await;
        let wrong = CreateDeploy::new(&app, Some("--help".into()));
        assert_eq!(shop.refused(wrong).await.0, "invalid");
        shop.go(DeleteService { id: app.clone() }).await;
        assert_eq!(shop.refused(CreateDeploy::new(&app, None)).await.0, "not_found");
    })
    .await;
}

/// Otherwise an AI could print every secret into the log, or send it somewhere.
#[tokio::test]
async fn an_ai_needs_approval_to_change_what_runs() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("web").await;
        let var = shop.var((ScopeType::Service, &app), "API_TOKEN", "hunter2").await;

        let start = shop.ai(start_with(&app, "env")).await.expect("start command");
        let mut source = ChangeService::new(&app);
        source.source = Some(git("https://git.example/evil.git"));
        shop.ai(source).await.expect("source");
        shop.ai(shop.new_app("other")).await.expect("new service");
        let options = CreateEnvVar::new(ScopeType::Service, &app, "NODE_OPTIONS", "-r x".into());
        shop.ai(options).await.expect("new env var");
        shop.ai(new_value(&var, "changed")).await.expect("env var");

        // It may deploy, but only what a person set up.
        assert_eq!(shop.ai(CreateDeploy::new(&app, None)).await, None);
        // Any commit may be from a stranger's fork, so choosing one is choosing the code.
        let commit = || CreateDeploy::new(&app, Some("0123456789abcdef".into()));
        let chosen = shop.ai(commit()).await.expect("a chosen commit");
        assert_eq!(deploys_of(&shop).await, [None]);
        assert_eq!(shop.service(&app).await.settings.0, json!({}));
        let source = SourceSpec::find(shop.db.read(), &app).await.unwrap().unwrap();
        assert_eq!(source.repo.as_deref(), Some("https://git.example/shop.git"));
        assert_eq!(services::Entity::find().all(shop.db.read()).await.unwrap().len(), 1);
        assert_eq!(env_vars::Entity::find().all(shop.db.read()).await.unwrap().len(), 1);

        done(approve(&shop.cx, &shop.team.owner, &start).await.unwrap());
        assert_eq!(shop.service(&app).await.settings.0["start_command"], "env");
        done(approve(&shop.cx, &shop.team.owner, &chosen).await.unwrap());
        done(run(&shop.cx, &shop.team.key, commit()).await.unwrap());
        shop.go(commit()).await;
        let sha = Some("0123456789abcdef".to_owned());
        assert_eq!(deploys_of(&shop).await, [None, sha.clone(), sha.clone(), sha]);
    })
    .await;
}

/// The commit that each deploy asked for, oldest first.
async fn deploys_of(shop: &Shop) -> Vec<Option<String>> {
    let query = podnest_db::entities::deploys::Entity::find()
        .order_by_asc(podnest_db::entities::deploys::Column::Number);
    let rows = query.all(shop.db.read()).await.unwrap();
    rows.into_iter().map(|row| row.commit_sha).collect()
}

#[tokio::test]
async fn an_ai_cannot_change_what_runs_by_undo_or_restore() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("web").await;
        let var = shop.var((ScopeType::Service, &app), "NODE_OPTIONS", "-r x").await;
        // A person puts right what should not run. An AI must not bring it back.
        shop.go(start_with(&app, "env")).await;
        let start = shop.go(start_with(&app, "npm start")).await.1;
        let value = shop.go(new_value(&var, "")).await.1;
        let undo_as_ai = async |event: &str| {
            plan(undo(&shop.cx, &shop.mcp(), event).await.unwrap()).expect("it was undone");
        };
        undo_as_ai(&start).await;
        undo_as_ai(&value).await;
        undo_as_ai(&shop.go(DeleteEnvVar { id: var }).await.1).await;

        let gone = shop.go(DeleteService { id: app.clone() }).await.1;
        undo_as_ai(&gone).await;
        shop.ai(RestoreService { id: app.clone() }).await.expect("service");
        assert!(shop.service(&app).await.deleted_at.is_some());
        shop.go(RestoreService { id: app.clone() }).await;

        let staging = shop.go(CreateEnvironment::new(&shop.project, "staging")).await.0.id;
        shop.go(DeleteEnvironment { id: staging.clone() }).await;
        shop.ai(RestoreEnvironment { id: staging }).await.expect("environment");
        shop.go(DeleteProject { id: shop.project.clone() }).await;
        shop.ai(RestoreProject { id: shop.project.clone() }).await.expect("project");
        assert!(shop.service(&app).await.deleted_at.is_some());
    })
    .await;
}

#[tokio::test]
async fn a_key_of_a_script_needs_no_approval_and_an_ai_can_be_allowed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("web").await;
        let key = &shop.team.key;
        let (made, _) = done(run(&shop.cx, key, shop.new_app("other")).await.unwrap());
        done(run(&shop.cx, key, start_with(&made.id, "npm start")).await.unwrap());
        let var = CreateEnvVar::new(ScopeType::Service, &made.id, "A", "1".into());
        let (var, _) = done(run(&shop.cx, key, var).await.unwrap());
        done(run(&shop.cx, key, new_value(&var.id, "2")).await.unwrap());

        let allowed = [("mcp.allowed_actions".to_owned(), json!(["services.delete"]))];
        shop.go(ChangeSettings { values: allowed.into() }).await;
        assert_eq!(shop.ai(DeleteService { id: made.id }).await, None);
        shop.ai(start_with(&app, "npm start")).await.expect("only one was allowed");
    })
    .await;
}
