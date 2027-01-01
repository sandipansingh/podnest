//! Every way to make a service must pass the same checks, whoever wrote it. An area that makes
//! services without being in `Way` fails the first test here.

use std::{collections::BTreeSet, fs, path::Path};

use podnest_actions::{
    Action, Actor, ActorKind, Cx, LOCAL_SERVER, Outcome, Ref,
    areas::{
        compose::{ChangeCompose, CreateCompose, DeleteCompose, RestoreCompose, Stack, count_live},
        copies::{DuplicateEnvironment, DuplicateProject, DuplicateService},
        databases::{CreateDatabase, DeleteDatabase, NewDatabase, RestoreDatabase},
        deploys::{Rollback, switch_group},
        gate,
        imports::{Found, FoundEnvironment, FoundProject, FoundService, RunImport, What},
        previews::{Branches, Pull, SetPreviews, UpdatePreview},
        projects::CreateProject,
        services::{ChangeService, CreateService, DeleteService, RestoreService, SourceSpec},
        team_moves::MoveProject,
        templates::{
            CreateTeamTemplate, DeleteTemplateService, InstallTemplate, RestoreTemplateService,
            TeamTemplateContent, template_id,
        },
    },
    run,
    testing::Team,
};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    Db,
    entities::*,
    kinds::{
        ConnectionKind, DeployState, DeployTrigger, ScopeType, ServerKind, ServiceKind, SourceKind,
    },
    queue,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::json;

const FILE: &str = "services: { web: { image: nginx, mem_limit: 512m, cpus: 1 } }";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    App,
    /// From a pasted Dockerfile.
    Pasted,
    Compose,
    Database,
    Preview,
    PreviewOfBranch,
    PreviewOfCompose,
    Copy,
    CopyOfCompose,
    CopyOfEnvironment,
    CopyOfProject,
    Import,
    Template,
    OwnTemplate,
}

impl Way {
    const ALL: [Self; 14] = [
        Self::App,
        Self::Pasted,
        Self::Compose,
        Self::Database,
        Self::Preview,
        Self::PreviewOfBranch,
        Self::PreviewOfCompose,
        Self::Copy,
        Self::CopyOfCompose,
        Self::CopyOfEnvironment,
        Self::CopyOfProject,
        Self::Import,
        Self::Template,
        Self::OwnTemplate,
    ];
    /// What makes a service from another one.
    const COPIES: [Self; 7] = [
        Self::Preview,
        Self::PreviewOfBranch,
        Self::PreviewOfCompose,
        Self::Copy,
        Self::CopyOfCompose,
        Self::CopyOfEnvironment,
        Self::CopyOfProject,
    ];

    /// The folder in `areas` that makes them.
    fn area(self) -> &'static str {
        match self {
            Self::App | Self::Pasted => "services",
            Self::Compose => "compose",
            Self::Database => "databases",
            Self::Preview | Self::PreviewOfBranch | Self::PreviewOfCompose => "previews",
            Self::Copy | Self::CopyOfCompose | Self::CopyOfEnvironment | Self::CopyOfProject => {
                "copies"
            }
            Self::Import => "imports",
            Self::Template | Self::OwnTemplate => "templates",
        }
    }
}

struct Wish {
    environment: String,
    server: String,
    source: Option<SourceSpec>,
}

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
    /// An app with previews, from a private repository. For the ways of Compose a project.
    app: String,
}

impl Shop {
    async fn new(db: Db, way: Way) -> Self {
        let (cx, team) = Team::new(db).await;
        let mut shop = Self { cx, team, environment: String::new(), app: String::new() };
        shop.environment = shop.place(&shop.team, "Shop").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        connections::Entity::insert(connections::ActiveModel {
            id: Set("con_1".into()),
            team_id: Set(shop.team.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set("gitea".into()),
            name: Set("Git".into()),
            settings_sealed: Set("x".to_owned().into()),
            status: Set("ok".into()),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        if way == Way::CopyOfCompose {
            let new = CreateCompose::new(&shop.environment, "Site", Stack::new(FILE));
            shop.app = made(run(&shop.cx, &shop.team.owner, new).await).id;
            return shop;
        }
        shop.app = if way == Way::PreviewOfCompose {
            let mut new = CreateCompose::new(&shop.environment, "Site", Stack::new(""));
            new.source = Some(private());
            made(run(&shop.cx, &shop.team.owner, new).await).id
        } else {
            let mut new = CreateService::new(&shop.environment, ServiceKind::App, "Site");
            new.source = Some(private());
            made(run(&shop.cx, &shop.team.owner, new).await).id
        };
        let mut on = SetPreviews::of_pulls(shop.app.clone(), true);
        on.branches = Some(Branches { on: true, ..Default::default() });
        run(&shop.cx, &shop.team.owner, on).await.unwrap();
        shop
    }

    /// The first environment of a new project.
    async fn place(&self, team: &Team, name: &str) -> String {
        let new = CreateProject::new(&team.id, name);
        let project = made(run(&self.cx, &team.owner, new).await).id;
        let first = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(self.cx.db.read());
        first.await.unwrap().unwrap().id
    }

    fn wish(&self) -> Wish {
        Wish { environment: self.environment.clone(), server: LOCAL_SERVER.into(), source: None }
    }

    /// Puts a one-click service in the list.
    async fn list_template(&self) {
        let definition = json!({
            "slug": "blog", "name": "Blog", "version": "1", "compose": FILE,
            "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
            "variables": [{ "name": "KEY", "make": "input" }],
        });
        let tx = self.cx.db.begin_write().await.unwrap();
        templates::Entity::delete_many().exec(&*tx).await.unwrap();
        templates::Entity::insert(templates::ActiveModel {
            id: Set(template_id("blog")),
            slug: Set("blog".into()),
            name: Set("Blog".into()),
            version: Set("1".into()),
            source: Set("https://example.com".into()),
            license: Set("MIT".into()),
            definition: Set(definition.to_string()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// The owner saved it before, so that only the install itself is asked about.
    async fn own_template(&self) -> String {
        let content: TeamTemplateContent = serde_json::from_value(json!({
            "name": new_id("own"), "compose": FILE, "variables": [{ "name": "KEY", "from": "person" }],
        }))
        .unwrap();
        made(self.act(CreateTeamTemplate::new(&self.team.id, content)).await).id
    }

    async fn make(&self, way: Way, actor: &Actor, wish: Wish) -> Result<Outcome<Ref>> {
        match way {
            Way::App => {
                let mut new = CreateService::new(wish.environment, ServiceKind::App, "New");
                new.server_id = wish.server;
                new.source = wish.source;
                run(&self.cx, actor, new).await
            }
            Way::Pasted => {
                let mut new = CreateService::new(wish.environment, ServiceKind::App, "New");
                new.server_id = wish.server;
                new.dockerfile = Some("FROM alpine".into());
                run(&self.cx, actor, new).await
            }
            Way::Compose => {
                let file = if wish.source.is_some() { "" } else { FILE };
                let mut new = CreateCompose::new(wish.environment, "New", Stack::new(file));
                new.server_id = wish.server;
                new.source = wish.source;
                run(&self.cx, actor, new).await
            }
            Way::Database => {
                let new = NewDatabase {
                    environment_id: wish.environment,
                    server_id: wish.server,
                    name: "New".into(),
                    engine: "postgres".into(),
                    ..Default::default()
                };
                run(&self.cx, actor, CreateDatabase::new(new)?).await
            }
            Way::Preview | Way::PreviewOfCompose => {
                let pull = Pull {
                    repo: "acme/shop".into(),
                    number: 1,
                    title: "New".into(),
                    branch: "new".into(),
                    commit: "1".repeat(40),
                    into: "main".into(),
                    from_fork: false,
                    open: true,
                    author: None,
                    from_repo: None,
                    changed_at: None,
                    labels: None,
                    relabeled: false,
                    main: None,
                };
                run(&self.cx, actor, UpdatePreview::new(&self.app, "gitea", pull)).await
            }
            Way::PreviewOfBranch => {
                let commit = "1".repeat(40);
                let new = UpdatePreview::of_branch(&self.app, "acme/shop", "new", &commit, "New");
                run(&self.cx, actor, new).await
            }
            Way::Copy | Way::CopyOfCompose => {
                let mut copy = DuplicateService::new(&self.app, "New");
                copy.environment_id = Some(wish.environment);
                run(&self.cx, actor, copy).await
            }
            Way::CopyOfEnvironment => {
                run(&self.cx, actor, DuplicateEnvironment::new(wish.environment, "New")).await
            }
            Way::CopyOfProject => {
                let db = self.cx.db.read();
                let place = environments::Entity::find_by_id(wish.environment).one(db).await?;
                let project = place.unwrap().project_id;
                run(&self.cx, actor, DuplicateProject::new(project, "New")).await
            }
            Way::Template | Way::OwnTemplate => {
                let template = match way {
                    Way::Template => {
                        self.list_template().await;
                        "blog".into()
                    }
                    _ => self.own_template().await,
                };
                let mut new = InstallTemplate::new(&self.cx, template, wish.environment, "New");
                new.server_id = wish.server;
                Ok(match run(&self.cx, actor, new).await? {
                    Outcome::Done { value, audit_event_id } => {
                        Outcome::Done { value: Ref { id: value.id }, audit_event_id }
                    }
                    Outcome::Waiting { plan_id, change } => Outcome::Waiting { plan_id, change },
                })
            }
            Way::Import => {
                let db = self.cx.db.read();
                let place = environments::Entity::find_by_id(wish.environment).one(db).await?;
                let project = projects::Entity::find_by_id(place.unwrap().project_id).one(db);
                let team_id = project.await?.unwrap().team_id;
                let what = What::App {
                    source: wish.source,
                    settings: [].into(),
                    dockerfile: None,
                    auto_deploy: true,
                };
                let environment = FoundEnvironment {
                    name: "production".into(),
                    services: vec![FoundService::new("New", what)],
                    ..Default::default()
                };
                let project = FoundProject {
                    name: "New".into(),
                    environments: vec![environment],
                    ..Default::default()
                };
                let found = Found { projects: vec![project], ..Default::default() };
                let mut import = RunImport::new(team_id, found);
                import.server_id = wish.server;
                Ok(match run(&self.cx, actor, import).await? {
                    Outcome::Done { value, audit_event_id } => {
                        Outcome::Done { value: Ref { id: value.id }, audit_event_id }
                    }
                    Outcome::Waiting { plan_id, change } => Outcome::Waiting { plan_id, change },
                })
            }
        }
    }

    /// The limit of the whole team, in place of the one before.
    async fn limit(&self, services_max: Option<i64>, memory_mb: Option<i64>) {
        let tx = self.cx.db.begin_write().await.unwrap();
        limits::Entity::delete_many().exec(&*tx).await.unwrap();
        limits::Entity::insert(limits::ActiveModel {
            id: Set(new_id("lim")),
            scope_type: Set(ScopeType::Team),
            scope_id: Set(self.team.id.clone()),
            services_max: Set(services_max),
            memory_mb: Set(memory_mb),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn count(&self) -> u64 {
        services::Entity::find().count(self.cx.db.read()).await.unwrap()
    }

    /// A key that may do only this.
    async fn key(&self, permissions: &[&str]) -> Actor {
        let id = new_id("key");
        let tx = self.cx.db.begin_write().await.unwrap();
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.team.id.clone()),
            user_id: Set(Some(self.team.owner.id.clone())),
            name: Set("small".into()),
            token_hash: Set(id.clone()),
            permissions: Set(Json(json!(permissions))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        Actor { kind: ActorKind::ApiKey, id, ip: None }
    }

    async fn act<A: Action>(&self, action: A) -> Result<Outcome<A::Output>> {
        run(&self.cx, &self.team.owner, action).await
    }

    /// As if `engine` had deployed what is saved now.
    async fn goes_live(&self, way: Way, id: &str, memory_mb: u32) -> String {
        let tx = self.cx.db.begin_write().await.unwrap();
        let service = services::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
        let of = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(id));
        let number = of.count(&*tx).await.unwrap() as i64 + 1;
        let deploy = new_id("dep");
        let mut settings = service.settings.0.clone();
        if way == Way::Compose {
            settings["total_memory_mb"] = json!(memory_mb);
        }
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(deploy.clone()),
            service_id: Set(id.to_owned()),
            number: Set(number),
            state: Set(DeployState::Ready),
            url_id: Set(new_id("u")),
            settings: Set(Json(settings)),
            trigger: Set(DeployTrigger::Manual),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let mut service = service.into_active_model();
        service.live_deploy_id = Set(Some(deploy.clone()));
        service.update(&*tx).await.unwrap();
        if way == Way::Compose {
            count_live(&tx, id).await.unwrap();
        }
        tx.commit().await.unwrap();
        deploy
    }

    async fn set_state(&self, deploy_id: &str, state: DeployState) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = deploys::Entity::find_by_id(deploy_id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.state = Set(state);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Saves another memory limit for the next deploy.
    async fn resize(&self, way: Way, id: &str, memory_mb: u32) -> Result<()> {
        match way {
            Way::App | Way::Pasted => {
                let mut change = ChangeService::new(id);
                change.settings.insert("memory_mb".into(), json!(memory_mb));
                self.act(change).await.map(drop)
            }
            Way::Compose => {
                let mut change = ChangeCompose::new(id);
                change.compose = Some(FILE.replace("512", &memory_mb.to_string()).into());
                self.act(change).await.map(drop)
            }
            _ => unreachable!("a change of it is live at once"),
        }
    }
}

/// From a repository that only the connection can read.
fn private() -> SourceSpec {
    SourceSpec {
        connection_id: Some("con_1".into()),
        repo: Some("acme/shop".into()),
        branch: Some("main".into()),
        ..SourceSpec::of(SourceKind::Git)
    }
}

fn made<T>(outcome: Result<Outcome<T>>) -> T {
    match outcome.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for a yes"),
    }
}

fn refused<T>(outcome: Result<T>) -> Error {
    outcome.err().expect("it must be refused")
}

#[test]
fn every_area_that_makes_services_is_tested_here() {
    fn code(folder: &Path) -> String {
        let mut all = String::new();
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if path.is_dir() {
                all += &code(&path);
            } else if name.ends_with(".rs") && !name.contains("tests") {
                all += &fs::read_to_string(&path).unwrap();
            }
        }
        all
    }
    let areas = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/areas");
    let mut makers = BTreeSet::new();
    for entry in fs::read_dir(areas).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && code(&path).contains("services::Entity::insert") {
            makers.insert(path.file_name().unwrap().to_str().unwrap().to_owned());
        }
    }
    let known = Way::ALL.map(|way| way.area().to_owned()).into();
    assert_eq!(makers, known, "add the new way to `Way` in this file, so that it gets every check");
}

/// Each way gets an install of its own, on both databases.
async fn each(ways: &[Way], test: impl AsyncFn(Shop, Way)) {
    for way in ways {
        eprintln!("way: {way:?}");
        both(|db| async { test(Shop::new(db, *way).await, *way).await }).await;
    }
}

#[tokio::test]
async fn no_way_gets_around_the_limits() {
    each(&Way::ALL, async |shop, way| {
        shop.limit(Some(1), None).await;
        let error = refused(shop.make(way, &shop.team.owner, shop.wish()).await);
        assert_eq!(error.code(), "conflict", "{error}");
        // What is there has 512 MB.
        shop.limit(None, Some(600)).await;
        let error = refused(shop.make(way, &shop.team.owner, shop.wish()).await);
        assert_eq!(error.code(), "conflict", "{error}");
        assert_eq!(shop.count().await, 1);
    })
    .await;
}

#[tokio::test]
async fn no_way_out_of_the_bin_gets_around_the_limits() {
    each(
        &[Way::App, Way::Pasted, Way::Compose, Way::Database, Way::Template, Way::OwnTemplate],
        async |shop, way| {
            let id = made(shop.make(way, &shop.team.owner, shop.wish()).await).id;
            let back = match way {
                Way::App | Way::Pasted => {
                    shop.act(DeleteService { id: id.clone() }).await.unwrap();
                    shop.limit(Some(1), None).await;
                    shop.act(RestoreService { id }).await
                }
                Way::Compose => {
                    shop.act(DeleteCompose { id: id.clone() }).await.unwrap();
                    shop.limit(Some(1), None).await;
                    shop.act(RestoreCompose { id }).await
                }
                Way::Template | Way::OwnTemplate => {
                    shop.act(DeleteTemplateService { id: id.clone() }).await.unwrap();
                    shop.limit(Some(1), None).await;
                    shop.act(RestoreTemplateService { id }).await
                }
                _ => {
                    shop.act(DeleteDatabase { id: id.clone() }).await.unwrap();
                    shop.limit(Some(1), None).await;
                    shop.act(RestoreDatabase { id }).await
                }
            };
            assert_eq!(refused(back).code(), "conflict");
        },
    )
    .await;
}

/// Smaller settings that nobody deployed change nothing about what runs.
#[tokio::test]
async fn what_still_runs_counts_in_the_limits() {
    each(&[Way::App, Way::Pasted, Way::Compose], async |shop, way| {
        let id = made(shop.make(way, &shop.team.owner, shop.wish()).await).id;
        let big = shop.goes_live(way, &id, 512).await;
        shop.limit(None, Some(1100)).await;
        shop.resize(way, &id, 16).await.unwrap();
        // 512 and 512 run, so there is no room for another 512.
        let error = refused(shop.make(Way::App, &shop.team.owner, shop.wish()).await);
        assert_eq!(error.code(), "conflict", "{error}");

        shop.goes_live(way, &id, 16).await;
        made(shop.make(Way::App, &shop.team.owner, shop.wish()).await);
        // Going back would run the large one again.
        let error = refused(shop.act(Rollback { deploy_id: big.clone() }).await);
        assert_eq!(error.code(), "conflict", "{error}");
        shop.limit(None, Some(2000)).await;
        shop.act(Rollback { deploy_id: big }).await.unwrap();
    })
    .await;
}

/// A deploy keeps the settings it was started with, however long it takes.
#[tokio::test]
async fn what_is_about_to_run_counts_in_the_limits() {
    each(&[Way::App, Way::Pasted, Way::Compose], async |shop, way| {
        let id = made(shop.make(way, &shop.team.owner, shop.wish()).await).id;
        let big = shop.goes_live(way, &id, 512).await;
        shop.resize(way, &id, 16).await.unwrap();
        shop.goes_live(way, &id, 16).await;
        shop.limit(None, Some(1100)).await;
        let another = async || shop.make(Way::App, &shop.team.owner, shop.wish()).await;

        shop.set_state(&big, DeployState::Building).await;
        let error = refused(another().await);
        assert_eq!(error.code(), "conflict", "{error}");

        // Going back was allowed, but `engine` has not done it yet.
        shop.set_state(&big, DeployState::Ready).await;
        shop.act(Rollback { deploy_id: big.clone() }).await.unwrap();
        let error = refused(another().await);
        assert_eq!(error.code(), "conflict", "{error}");

        let tx = shop.cx.db.begin_write().await.unwrap();
        queue::cancel_waiting(&tx, &switch_group(&id)).await.unwrap();
        tx.commit().await.unwrap();
        made(another().await);
    })
    .await;
}

/// An app that runs on several servers uses its memory on each of them.
#[tokio::test]
async fn every_copy_on_another_server_counts_in_the_limits() {
    each(&[Way::App], async |shop, way| {
        let id = made(shop.make(way, &shop.team.owner, shop.wish()).await).id;
        // There is room for the two apps and one more.
        shop.limit(None, Some(1600)).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_2".into()),
            name: Set("second".into()),
            kind: Set(ServerKind::Ssh),
            roles: Set(Json(json!(["run", "build"]))),
            builds_at_once: Set(1),
            status: Set("ok".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        service_servers::Entity::insert(service_servers::ActiveModel {
            id: Set(new_id("ssv")),
            service_id: Set(id),
            server_id: Set("srv_2".into()),
            replicas: Set(1),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let error = refused(shop.make(way, &shop.team.owner, shop.wish()).await);
        assert_eq!(error.code(), "conflict", "{error}");

        let tx = shop.cx.db.begin_write().await.unwrap();
        service_servers::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        made(shop.make(way, &shop.team.owner, shop.wish()).await);
    })
    .await;
}

#[tokio::test]
async fn no_way_reaches_another_team() {
    each(&Way::ALL, async |shop, way| {
        let other = Team::add(&shop.cx, "other").await;
        let theirs = shop.place(&other, "Theirs").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_theirs".into()),
            team_id: Set(Some(other.id.clone())),
            name: Set("theirs".into()),
            kind: Set(ServerKind::Ssh),
            roles: Set(Json(json!(["run", "build"]))),
            builds_at_once: Set(1),
            status: Set("ok".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        if [Way::App, Way::Pasted, Way::Compose, Way::Database, Way::Template, Way::OwnTemplate]
            .contains(&way)
        {
            let wish = Wish { server: "srv_theirs".into(), ..shop.wish() };
            refused(shop.make(way, &shop.team.owner, wish).await);
        }
        if way == Way::Import {
            // It goes on without what is refused.
            let wish = Wish { server: "srv_theirs".into(), ..shop.wish() };
            made(shop.make(way, &shop.team.owner, wish).await);
            let wish = Wish { source: Some(private()), ..shop.wish() };
            let small = shop.key(&["projects.create", "environments.create", "services.*"]).await;
            made(shop.make(way, &small, wish).await);
            assert_eq!(shop.count().await, 1);
        }
        if [Way::Preview, Way::PreviewOfBranch, Way::PreviewOfCompose].contains(&way) {
            // It is always beside its app, so the app is what a stranger would name.
            let error = refused(shop.make(way, &other.owner, shop.wish()).await);
            assert_eq!(error.code(), "not_found", "{error}");
            return;
        }
        let wish = Wish { environment: theirs, ..shop.wish() };
        let error = refused(shop.make(way, &shop.team.owner, wish).await);
        assert_eq!(error.code(), "not_found", "{error}");
        // And they cannot take what is here.
        if Way::COPIES.contains(&way) {
            let error = refused(shop.make(way, &other.owner, shop.wish()).await);
            assert_eq!(error.code(), "not_found", "{error}");
        }
        assert_eq!(shop.count().await, 1);
    })
    .await;
}

/// Whoever takes code through a connection can read it.
#[tokio::test]
async fn every_way_asks_for_the_right_to_use_a_connection() {
    each(&[Way::App, Way::Compose], async |shop, way| {
        let wish = || Wish { source: Some(private()), ..shop.wish() };
        let small = shop.key(&["services.*"]).await;
        let error = refused(shop.make(way, &small, wish()).await).public_message();
        assert!(error.contains("connections.read"), "{error}");
        let enough = shop.key(&["services.*", "connections.read"]).await;
        let id = made(shop.make(way, &enough, wish()).await).id;

        // Another repository of the same connection is just as private.
        let mut other = private();
        other.repo = Some("acme/salaries".into());
        let error = if way == Way::App {
            let mut change = ChangeService::new(&id);
            change.source = Some(other);
            refused(run(&shop.cx, &small, change).await)
        } else {
            let mut change = ChangeCompose::new(&id);
            change.source = Some(other);
            refused(run(&shop.cx, &small, change).await)
        };
        assert!(error.public_message().contains("connections.read"), "{error}");
    })
    .await;
}

/// Env vars have a permission of their own, so making a project is no way around it.
#[tokio::test]
async fn env_vars_of_a_new_project_need_their_own_right() {
    each(&[Way::Compose, Way::Template, Way::OwnTemplate], async |shop, way| {
        shop.list_template().await;
        let template = match way {
            Way::OwnTemplate => shop.own_template().await,
            _ => "blog".into(),
        };
        let make = async |actor: Actor| {
            if way == Way::Compose {
                let mut stack = Stack::new(FILE);
                stack.env.insert("KEY".into(), "hunter2".into());
                let new = CreateCompose::new(&shop.environment, "New", stack);
                return run(&shop.cx, &actor, new).await.map(drop);
            }
            let mut new = InstallTemplate::new(&shop.cx, &template, &shop.environment, "New");
            new.variables.insert("KEY".into(), "hunter2".into());
            run(&shop.cx, &actor, new).await.map(drop)
        };
        let error = refused(make(shop.key(&["services.*"]).await).await).public_message();
        assert!(error.contains("env_vars.create"), "{error}");
        make(shop.key(&["services.*", "env_vars.create"]).await).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_ai_makes_nothing_without_a_yes() {
    each(&Way::ALL, async |shop, way| {
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let outcome = shop.make(way, &ai, shop.wish()).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }));
        assert_eq!(shop.count().await, 1);
    })
    .await;
}

/// Or everyone could open the copy of an app that asks for a sign-in.
#[tokio::test]
async fn every_copy_keeps_the_login_gate() {
    each(&Way::COPIES, async |shop, way| {
        let on = gate::SetLoginGate { service_id: shop.app.clone(), on: true };
        shop.act(on).await.unwrap();
        made(shop.make(way, &shop.team.owner, shop.wish()).await);
        let db = shop.cx.db.read();
        let all = services::Entity::find().all(db).await.unwrap();
        assert_eq!(all.len(), 2);
        for service in all {
            assert!(gate::is_on(db, &service.id).await.unwrap(), "{}", service.name);
        }
    })
    .await;
}

/// A project that comes from another team makes no service, so it is not in `Way`. But the team has
/// one more after it, so it must pass the same checks.
#[tokio::test]
async fn a_project_from_another_team_passes_the_same_checks() {
    both(|db| async move {
        let shop = Shop::new(db, Way::App).await;
        let other = Team::add(&shop.cx, "other").await;
        let theirs = shop.place(&other, "Theirs").await;
        let new = CreateService::new(&theirs, ServiceKind::App, "New");
        let app = made(run(&shop.cx, &other.owner, new).await).id;
        let on = gate::SetLoginGate { service_id: app.clone(), on: true };
        run(&shop.cx, &other.owner, on).await.unwrap();
        let place = environments::Entity::find_by_id(theirs).one(shop.cx.db.read()).await;
        let project_id = place.unwrap().unwrap().project_id;
        // As if `engine` had done its work.
        let tx = shop.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let come = async |actor: &Actor| {
            let to = MoveProject { project_id: project_id.clone(), team_id: shop.team.id.clone() };
            run(&shop.cx, actor, to).await
        };

        // Whoever is only in one of the teams reaches nothing, also the AI and the key of one.
        let ai = Actor { kind: ActorKind::Mcp, ..other.key.clone() };
        for actor in [&shop.team.owner, &other.owner, &other.key, &ai] {
            assert_eq!(refused(come(actor).await).code(), "not_found");
        }

        let tx = shop.cx.db.begin_write().await.unwrap();
        members::Entity::insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(other.id.clone()),
            user_id: Set(shop.team.owner.id.clone()),
            role_id: Set(podnest_actions::ROLE_OWNER.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        for (services, memory) in [(Some(1), None), (None, Some(600))] {
            shop.limit(services, memory).await;
            let error = refused(come(&shop.team.owner).await);
            assert!(error.public_message().contains("limit"), "{error}");
        }
        shop.limit(None, None).await;
        made(come(&shop.team.owner).await);
        assert!(gate::is_on(shop.cx.db.read(), &app).await.unwrap());
    })
    .await;
}
