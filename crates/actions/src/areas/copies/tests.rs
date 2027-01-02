use podnest_core::Secret;
use podnest_db::{
    Db,
    entities::{limits, *},
    kinds::{DeployState, ServerKind, SourceKind, VolumeKind},
    sea_orm::{ActiveModelTrait, ColumnTrait, IntoActiveModel, QueryFilter, QueryOrder},
    testing::both,
    values::Json,
};

use super::*;
use crate::{
    Actor, ActorKind, LOCAL_SERVER, Outcome, ROLE_ADMIN, ROLE_MEMBER,
    areas::{
        compose::{CreateCompose, Stack, StackSettings, Web},
        databases::{CreateDatabase, NewDatabase},
        deploy_times::{self, DeployTimes, QuietTime, SetDeployTimes},
        deploy_waits,
        deploys::CreateDeploy,
        disk::{self, WatchDisk, Watched},
        env_vars::{ConnectDatabase, CreateEnvVar, DatabasePart},
        environments::CreateEnvironment,
        gate,
        git_polls::{self, Looked, SetGitPoll},
        notes::{SetNote, note_of},
        projects::CreateProject,
        self_heal::{self, Seen, SetSelfHeal},
        services::{CreateService, SourceSpec},
        site_rules,
        teams::limits::{Amounts, CreateLimit},
        volumes::{CreateFile, CreateVolume},
    },
    preview, run,
    testing::Team,
    undo,
};

struct Shop {
    db: Db,
    cx: Cx,
    team: Team,
    project: String,
    production: String,
    app: String,
    database: String,
}

impl Shop {
    /// A project with an app and a database that the app uses.
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db.clone()).await;
        let new = CreateProject::new(&team.id, "Shop");
        let project = done(run(&cx, &team.owner, new).await.unwrap()).0.id;
        let mut shop = Self {
            db,
            cx,
            team,
            project: project.clone(),
            production: String::new(),
            app: String::new(),
            database: String::new(),
        };
        shop.production = shop.environments(&project).await[0].id.clone();
        shop.app = shop.new_app(&shop.production, "shop").await;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: shop.production.clone(),
            server_id: LOCAL_SERVER.into(),
            name: "db".into(),
            engine: "postgres".into(),
            password: Some("correct-horse-battery".into()),
            ..Default::default()
        });
        shop.database = shop.go(new.unwrap()).await.0.id;
        let url = "postgres://app:correct-horse-battery@db:5432/app";
        shop.var(ScopeType::Service, &shop.app, "DATABASE_URL", url).await;
        shop.var(ScopeType::Environment, &shop.production, "MODE", "live").await;
        shop.var(ScopeType::Project, &shop.project, "SHOP_HOST", "shop").await;
        shop
    }

    async fn new_app(&self, environment: &str, name: &str) -> String {
        let mut new = CreateService::new(environment, ServiceKind::App, name);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some("https://git.example/shop.git".into());
        source.watch_paths = vec!["app/**".into()];
        new.source = Some(source);
        new.settings.insert("memory_mb".into(), json!(300));
        self.go(new).await.0.id
    }

    async fn go<A: Action>(&self, action: A) -> (A::Output, String) {
        done(run(&self.cx, &self.team.owner, action).await.unwrap())
    }

    async fn refused<A: Action>(&self, actor: &Actor, action: A) -> (&'static str, String) {
        let error = run(&self.cx, actor, action).await.err().expect("it was done");
        (error.code(), error.public_message())
    }

    async fn var(&self, kind: ScopeType, scope: &str, name: &str, value: &str) {
        self.go(CreateEnvVar::new(kind, scope, name, Secret::from(value))).await;
    }

    async fn environments(&self, project: &str) -> Vec<environments::Model> {
        environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .order_by_asc(environments::Column::Id)
            .all(self.db.read())
            .await
            .unwrap()
    }

    async fn services(&self, environment: &str) -> Vec<services::Model> {
        services::Entity::find()
            .filter(services::Column::EnvironmentId.eq(environment))
            .filter(services::Column::DeletedAt.is_null())
            .order_by_asc(services::Column::Id)
            .all(self.db.read())
            .await
            .unwrap()
    }

    async fn vars(&self, scope: &str) -> Vec<(String, String)> {
        let rows = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeId.eq(scope))
            .order_by_asc(env_vars::Column::Name)
            .all(self.db.read())
            .await
            .unwrap();
        let open = |row: env_vars::Model| {
            let value = crate::areas::env_vars::open(&self.cx, &row).unwrap().unwrap();
            (row.name, value.expose().to_owned())
        };
        rows.into_iter().map(open).collect()
    }

    async fn service(&self, id: &str) -> services::Model {
        let row = services::Entity::find_by_id(id).one(self.db.read()).await;
        row.unwrap().unwrap()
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

    /// Gives a person a role in only one project or environment.
    async fn only(&self, actor: &Actor, role: &str, project: &str, environment: Option<&str>) {
        let tx = self.db.begin_write().await.unwrap();
        members::Entity::delete_many()
            .filter(members::Column::UserId.eq(&actor.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(self.team.id.clone()),
            user_id: Set(actor.id.clone()),
            role_id: Set(role.into()),
            project_id: Set(Some(project.into())),
            environment_id: Set(environment.map(Into::into)),
        })
        .await;
    }

    async fn staging(&self) -> String {
        self.go(CreateEnvironment::new(&self.project, "staging")).await.0.id
    }
}

fn done<T>(outcome: Outcome<T>) -> (T, String) {
    match outcome {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn text(name: &str, value: &str) -> (String, String) {
    (name.into(), value.into())
}

#[tokio::test]
async fn a_copied_project_works_on_its_own() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        shop.staging().await;
        shop.go(gate::SetLoginGate { service_id: shop.app.clone(), on: true }).await;
        let mut rules = site_rules::ChangeSiteRules::new(&shop.app);
        rules.allow_ips = Some(vec!["203.0.113.7".into()]);
        shop.go(rules).await;
        let note = SetNote { service_id: shop.app.clone(), text: Some("Ask Dana first".into()) };
        shop.go(note).await;
        // Saved without its action, which needs a real connection to GitHub.
        let waits = settings::ActiveModel {
            id: Set("set_waits".into()),
            key: Set(format!("deploy_waits:{}", shop.app)),
            value: Set(Some(podnest_db::values::Json(json!({ "without_tests": true })))),
            ..Default::default()
        };
        let tx = db.begin_write().await.unwrap();
        settings::Entity::insert(waits).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let (copy, event) = shop.go(DuplicateProject::new(&shop.project, "Shop 2")).await;
        let project = projects::Entity::find_by_id(&copy.id).one(db.read()).await.unwrap().unwrap();
        assert_eq!((&*project.name, &*project.slug), ("Shop 2", "shop-2"));
        let environments = shop.environments(&copy.id).await;
        let kinds: Vec<_> = environments.iter().map(|one| (&*one.name, one.kind)).collect();
        use EnvironmentKind::{Production, Standard};
        assert_eq!(kinds, [("production", Production), ("staging", Standard)]);
        assert!(environments.iter().all(|one| one.network_subnet.is_none()));

        let services = shop.services(&environments[0].id).await;
        let [app, database] = &services[..] else { panic!("{services:?}") };
        assert_eq!((&*app.name, &*app.slug), ("shop", "shop-2"));
        assert_eq!((&*database.name, &*database.slug), ("db", "db-2"));
        assert_eq!((&app.live_deploy_id, &app.settings.0), (&None, &json!({ "memory_mb": 300 })));
        let shop = &shop;
        let source =
            |id: String| async move { SourceSpec::find(shop.db.read(), &id).await.unwrap() };
        assert_eq!(source(app.id.clone()).await, source(shop.app.clone()).await);

        // The copied app finds the copied database, with the same password.
        let url = "postgres://app:correct-horse-battery@db-2:5432/app";
        assert_eq!(shop.vars(&app.id).await, [text("DATABASE_URL", url)]);
        assert_eq!(shop.vars(&environments[0].id).await, [text("MODE", "live")]);
        assert_eq!(shop.vars(&copy.id).await, [text("SHOP_HOST", "shop-2")]);
        assert_eq!(shop.vars(&shop.project).await, [text("SHOP_HOST", "shop")]);

        // Not everyone may open the copy.
        assert!(gate::is_on(shop.db.read(), &app.id).await.unwrap());
        let rules = site_rules::read(shop.db.read(), &app.id).await.unwrap();
        assert_eq!(rules.allow_ips, ["203.0.113.7"]);
        // Nor does it deploy what failed its tests.
        assert!(deploy_waits::rule(shop.db.read(), &app.id).await.unwrap().is_some());
        assert!(!gate::is_on(shop.db.read(), &database.id).await.unwrap());
        let note = note_of(shop.db.read(), &app.id).await.unwrap();
        assert_eq!(note.as_deref(), Some("Ask Dana first"));

        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.services(&environments[0].id).await, []);
        assert_eq!(shop.services(&shop.production).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_copy_with_a_new_name_has_it_in_its_address() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let mut slugs = Vec::new();
        for (from, name) in [
            (&shop.app, "Billing"),
            (&shop.app, "Billing"),
            (&shop.app, "shop"),
            (&shop.database, "Test DB"),
        ] {
            let copy = shop.go(DuplicateService::new(from, name)).await.0.id;
            let row = services::Entity::find_by_id(copy).one(db.read()).await.unwrap().unwrap();
            slugs.push(row.slug);
        }
        assert_eq!(slugs, ["billing", "billing-2", "shop-2", "test-db"]);
    })
    .await;
}

#[tokio::test]
async fn a_copied_database_has_its_own_empty_storage() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let tx = db.begin_write().await.unwrap();
        let find =
            |id: String| databases::Entity::find().filter(databases::Column::ServiceId.eq(id));
        let mut row =
            find(shop.database.clone()).one(&*tx).await.unwrap().unwrap().into_active_model();
        row.public_port = Set(Some(5432));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let (copy, event) = shop.go(DuplicateService::new(&shop.database, "test db")).await;
        let old = find(shop.database.clone()).one(db.read()).await.unwrap().unwrap();
        let new = find(copy.id.clone()).one(db.read()).await.unwrap().unwrap();
        assert_eq!((&new.engine, &new.version), (&old.engine, &old.version));
        assert_eq!((new.public_port, new.tls), (None, false));
        let password = |row: &databases::Model| {
            let place = crate::areas::databases::password_place(&row.id);
            let sealed = row.password_sealed.as_ref().unwrap();
            shop.cx.secrets.open(sealed.as_str(), &place).unwrap()
        };
        assert_eq!(password(&new), password(&old));
        assert_ne!(new.password_sealed, old.password_sealed);

        let volume = |id: String| volumes::Entity::find().filter(volumes::Column::ServiceId.eq(id));
        let old = volume(shop.database.clone()).one(db.read()).await.unwrap().unwrap();
        let new = volume(copy.id.clone()).all(db.read()).await.unwrap();
        assert_eq!(new.len(), 1);
        assert_eq!((&new[0].mount_path, &new[0].marker_id), (&old.mount_path, &None));
        assert_ne!(new[0].id, old.id);

        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        let wanted = json!({ "handler": "databases.apply", "service_id": copy.id });
        assert!(jobs.iter().any(|job| job.payload.0 == wanted));

        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.services(&shop.production).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_copied_volume_keeps_its_owner() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let new = CreateVolume::new(&shop.app, "Uploads", "/uploads");
        shop.go(new.owned_by(Some("1000:1001".into()))).await;
        let (copy, _) = shop.go(DuplicateService::new(&shop.app, "test")).await;
        let rows = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(copy.id));
        let rows = rows.all(db.read()).await.unwrap();
        assert_eq!(crate::areas::volumes::owner_of(&rows[0]), Some((1000, 1001)));
    })
    .await;
}

#[tokio::test]
async fn what_must_not_be_shared_stays_with_the_original() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        shop.insert(domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(shop.app.clone()),
            host: Set("shop.example".into()),
            path: Set("/".into()),
            headers: Set(podnest_db::values::Json(json!({}))),
            access_rules: Set(podnest_db::values::Json(json!({}))),
            status: Set("ok".into()),
            ..Default::default()
        })
        .await;
        for (kind, name) in [(VolumeKind::Folder, "/srv/data"), (VolumeKind::Volume, "files")] {
            shop.insert(volumes::ActiveModel {
                id: Set(new_id("vol")),
                service_id: Set(shop.app.clone()),
                name: Set(name.into()),
                mount_path: Set(format!("/{name}")),
                kind: Set(kind),
                ..Default::default()
            })
            .await;
        }
        shop.insert(crons::ActiveModel {
            id: Set(new_id("cron")),
            service_id: Set(Some(shop.app.clone())),
            server_id: Set(None),
            name: Set("bills".into()),
            schedule: Set("0 0 1 * *".into()),
            time_zone: Set("UTC".into()),
            command: Set("send-bills".into()),
            run_if_missed: Set(true),
            enabled: Set(true),
            part: Set(None),
            overlap: Set(true),
            limit_minutes: Set(5),
            next_at: Set(Some(1)),
            run_as: Set(Some("33".into())),
            no_shell: Set(true),
            own_copy: Set(true),
        })
        .await;

        let new = DuplicateService::new(&shop.app, "copy");
        let change = crate::preview(&shop.cx, &shop.team.owner, new).await.unwrap();
        let said = change.warnings.join(" ");
        for word in ["domains", "Folders", "storage", "Cron", "first deploy"] {
            assert!(said.contains(word), "{word}: {said}");
        }
        let copy = shop.go(DuplicateService::new(&shop.app, "copy")).await.0.id;
        let hosts = domains::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(hosts.len(), 1);
        let volumes = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(&copy));
        let volumes = volumes.all(db.read()).await.unwrap();
        assert_eq!(volumes.iter().map(|one| &*one.name).collect::<Vec<_>>(), ["files"]);
        let cron = crons::Entity::find().filter(crons::Column::ServiceId.eq(&copy));
        let cron = cron.one(db.read()).await.unwrap().unwrap();
        assert_eq!((&*cron.command, cron.enabled), ("send-bills", false));
        assert_eq!((cron.overlap, cron.limit_minutes, cron.next_at), (true, 5, None));
        assert_eq!(cron.run_as.as_deref(), Some("33"));
        assert!(cron.no_shell && cron.own_copy);
    })
    .await;
}

#[tokio::test]
async fn an_environment_is_copied_inside_its_project() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let error = shop
            .refused(&shop.team.owner, DuplicateEnvironment::new(&shop.production, "Production"))
            .await;
        assert_eq!(error.0, "conflict");
        let (copy, event) = shop.go(DuplicateEnvironment::new(&shop.production, "staging")).await;
        let environments = shop.environments(&shop.project).await;
        assert_eq!(environments[1].id, copy.id);
        assert_eq!(environments[1].kind, EnvironmentKind::Standard);
        assert_eq!(shop.services(&copy.id).await.len(), 2);
        assert_eq!(shop.vars(&copy.id).await, [text("MODE", "live")]);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.services(&copy.id).await, []);
    })
    .await;
}

#[tokio::test]
async fn previews_are_never_copied_or_moved() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        let fork = shop.new_app(&staging, "fork").await;
        let tx = db.begin_write().await.unwrap();
        let row = environments::ActiveModel {
            id: Set(staging.clone()),
            kind: Set(EnvironmentKind::Preview),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let copy = shop.go(DuplicateProject::new(&shop.project, "Copy")).await.0.id;
        assert_eq!(shop.environments(&copy).await.len(), 1);
        let owner = &shop.team.owner;
        let mut out = DuplicateService::new(&fork, "out");
        out.environment_id = Some(shop.production.clone());
        let mut into = DuplicateService::new(&shop.app, "into");
        into.environment_id = Some(staging.clone());
        let refused = [
            shop.refused(owner, out).await,
            shop.refused(owner, into).await,
            shop.refused(owner, DuplicateEnvironment::new(&staging, "x")).await,
            shop.refused(owner, move_to(&fork, &shop.production)).await,
            shop.refused(owner, move_to(&shop.app, &staging)).await,
        ];
        for (code, message) in refused {
            assert_eq!(code, "conflict");
            assert!(message.contains("preview"), "{message}");
        }
    })
    .await;
}

fn move_to(service: &str, environment: &str) -> ChangeEnvironment {
    ChangeEnvironment { service_id: service.into(), environment_id: environment.into() }
}

#[tokio::test]
async fn a_copy_counts_towards_the_limits() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let limit = |scope, id: &str, most| {
            CreateLimit::new(scope, id, Amounts { services_max: Some(most), ..Default::default() })
        };
        shop.go(limit(ScopeType::Project, &shop.project, 3)).await;
        let owner = &shop.team.owner;
        let staging = DuplicateEnvironment::new(&shop.production, "staging");
        assert_eq!(shop.refused(owner, staging).await.0, "conflict");
        assert_eq!(shop.environments(&shop.project).await.len(), 1);

        // The limit of a project counts for its copy too, and the team's for both together.
        let copy = shop.go(DuplicateProject::new(&shop.project, "Copy")).await.0.id;
        let of_copy = limits::Entity::find().filter(limits::Column::ScopeId.eq(&copy));
        assert_eq!(of_copy.one(db.read()).await.unwrap().unwrap().services_max, Some(3));
        shop.go(limit(ScopeType::Team, &shop.team.id, 5)).await;
        let third = DuplicateProject::new(&shop.project, "Third");
        assert_eq!(shop.refused(owner, third).await.0, "conflict");
    })
    .await;
}

#[tokio::test]
async fn it_takes_someone_who_may_change_the_original() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let other = shop.go(CreateProject::new(&shop.team.id, "Other")).await.0.id;
        let there = shop.environments(&other).await[0].id.clone();
        let (admin, member) = (&shop.team.admin, &shop.team.member);
        for actor in [member, admin] {
            if actor.id == admin.id {
                // Admin of another project, and only reading here.
                shop.only(admin, ROLE_ADMIN, &other, None).await;
                shop.insert(members::ActiveModel {
                    id: Set(new_id("mbr")),
                    team_id: Set(shop.team.id.clone()),
                    user_id: Set(admin.id.clone()),
                    role_id: Set(ROLE_MEMBER.into()),
                    project_id: Set(Some(shop.project.clone())),
                    environment_id: Set(None),
                })
                .await;
            }
            let mut copy = DuplicateService::new(&shop.app, "mine");
            copy.environment_id = Some(there.clone());
            assert_eq!(shop.refused(actor, copy).await.0, "forbidden");
            let copy = DuplicateProject::new(&shop.project, "mine");
            assert_eq!(shop.refused(actor, copy).await.0, "forbidden");
            let copy = DuplicateEnvironment::new(&shop.production, "mine");
            assert_eq!(shop.refused(actor, copy).await.0, "forbidden");
            assert_eq!(shop.refused(actor, move_to(&shop.app, &there)).await.0, "forbidden");
        }
        // Who may change only staging cannot get at production's secrets.
        let staging = shop.staging().await;
        shop.only(admin, ROLE_ADMIN, &shop.project, Some(&staging)).await;
        let mut copy = DuplicateService::new(&shop.app, "mine");
        copy.environment_id = Some(staging.clone());
        assert_eq!(shop.refused(admin, copy).await.0, "forbidden");
        let app = shop.new_app(&staging, "worker").await;
        assert_eq!(shop.refused(admin, move_to(&app, &shop.production)).await.0, "forbidden");
        assert_eq!(shop.services(&staging).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn nothing_goes_to_another_team() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let other = Team::add(&shop.cx, "other").await;
        // One person who may do everything in both teams.
        shop.insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(other.id.clone()),
            user_id: Set(shop.team.owner.id.clone()),
            role_id: Set(crate::ROLE_OWNER.into()),
            ..Default::default()
        })
        .await;
        let project = shop.go(CreateProject::new(&other.id, "Theirs")).await.0.id;
        let there = shop.environments(&project).await[0].id.clone();
        let mut copy = DuplicateService::new(&shop.app, "copy");
        copy.environment_id = Some(there.clone());
        for (code, message) in [
            shop.refused(&shop.team.owner, copy).await,
            shop.refused(&shop.team.owner, move_to(&shop.app, &there)).await,
        ] {
            assert_eq!((code, message.contains("same team")), ("conflict", true), "{message}");
        }
        // Strangers do not learn that it exists.
        let copy = DuplicateProject::new(&shop.project, "copy");
        assert_eq!(shop.refused(&other.owner, copy).await.0, "not_found");
    })
    .await;
}

const WIKI: &str = "
services:
  web:
    image: wiki
    ports: ['8080:80']
    volumes: ['/mnt/films:/films', 'data:/data']
  db:
    image: postgres:17
    environment: { POSTGRES_PASSWORD: hidden-in-the-file }
volumes: { data: {} }
";

#[tokio::test]
async fn a_compose_project_is_copied_without_what_only_one_can_have() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let page = |host: Option<&str>| Web { host: host.map(Into::into), ..Web::new("web", 80) };
        let stack = Stack {
            web: vec![page(Some("wiki.example")), page(Some("www.wiki.example"))],
            open_ports: true,
            server_folders: vec!["/mnt/films".into()],
            env: [
                // Its own `db`, and the database and the app of the environment.
                ("OWN", "postgres://a:b@db:5432/x"),
                ("SHOP", "http://shop/api"),
            ]
            .map(|(name, value)| (name.to_owned(), Secret::from(value)))
            .into(),
            files: [("nginx.conf".to_owned(), Secret::from("own file"))].into(),
            ..Stack::new(WIKI)
        };
        let old = shop.go(CreateCompose::new(&shop.production, "wiki", stack)).await.0.id;
        // It runs on a Docker Swarm.
        let row = services::Entity::find_by_id(&old).one(db.read()).await.unwrap().unwrap();
        let mut settings = row.settings.0.clone();
        settings["swarm"] = json!(true);
        let mut row = row.into_active_model();
        row.settings = Set(podnest_db::values::Json(settings));
        let tx = db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let part = "postgres://a:b@wiki--db:5432/x";
        shop.var(ScopeType::Service, &shop.app, "WIKI", part).await;

        let copy = DuplicateEnvironment::new(&shop.production, "staging");
        let said = preview(&shop.cx, &shop.team.owner, copy).await.unwrap().warnings.join(" ");
        for word in ["ports", "/mnt/films", "Compose file"] {
            assert!(said.contains(word), "{word}: {said}");
        }
        let copy = shop.go(DuplicateEnvironment::new(&shop.production, "staging")).await.0.id;
        let all = shop.services(&copy).await;
        let wiki = all.iter().find(|one| one.kind == ServiceKind::Compose).unwrap();
        assert_eq!((&*wiki.name, &*wiki.slug), ("wiki", "wiki-2"));
        let settings = StackSettings::read(&wiki.settings.0).unwrap();
        assert_eq!((settings.open_ports, &*settings.server_folders), (false, &[] as &[String]));
        assert!(!settings.swarm);
        assert_eq!(settings.web, [page(None)]);
        settings.check().unwrap();
        // It is sealed for the copy, and only for that.
        let content = settings.open(&shop.cx, &wiki.id).unwrap();
        assert_eq!(content.compose.expose(), WIKI);
        assert_eq!(content.files["nginx.conf"].expose(), "own file");
        assert!(settings.open(&shop.cx, &old).is_err());
        assert!(!wiki.settings.0.to_string().contains("hidden-in-the-file"));
        let source = sources::Entity::find().filter(sources::Column::ServiceId.eq(&wiki.id));
        let source = source.one(db.read()).await.unwrap().unwrap();
        assert_eq!(source.kind, SourceKind::Inline);

        let vars = shop.vars(&wiki.id).await;
        let expected = [("OWN", "postgres://a:b@db:5432/x"), ("SHOP", "http://shop-2/api")];
        assert_eq!(vars, expected.map(|(name, value)| (name.into(), value.into())));
        let app = all.iter().find(|one| one.kind == ServiceKind::App).unwrap();
        let vars = shop.vars(&app.id).await;
        assert!(vars.contains(&("WIKI".into(), "postgres://a:b@wiki-2--db:5432/x".into())));
    })
    .await;
}

#[tokio::test]
async fn every_copy_of_a_compose_project_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let stack = Stack::new("services: { web: { image: wiki, ports: ['80'] } }");
        let wiki = shop.go(CreateCompose::new(&shop.production, "wiki", stack)).await.0.id;
        let owner = &shop.team.owner;

        let (copy, event) = shop.go(DuplicateService::new(&wiki, "second")).await;
        undo(&shop.cx, owner, &event).await.unwrap();
        let row = services::Entity::find_by_id(&copy.id).one(db.read()).await.unwrap().unwrap();
        assert!(row.deleted_at.is_some());
        assert_eq!(shop.services(&shop.production).await.len(), 3);

        let (copy, event) = shop.go(DuplicateEnvironment::new(&shop.production, "new")).await;
        undo(&shop.cx, owner, &event).await.unwrap();
        let row = environments::Entity::find_by_id(&copy.id).one(db.read()).await.unwrap();
        assert!(row.unwrap().deleted_at.is_some());

        let (copy, event) = shop.go(DuplicateProject::new(&shop.project, "new")).await;
        undo(&shop.cx, owner, &event).await.unwrap();
        let row = projects::Entity::find_by_id(&copy.id).one(db.read()).await.unwrap();
        assert!(row.unwrap().deleted_at.is_some());
    })
    .await;
}

#[tokio::test]
async fn a_one_click_service_is_installed_again_and_not_copied() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let id = new_id("svc");
        shop.insert(services::ActiveModel {
            id: Set(id.clone()),
            environment_id: Set(shop.production.clone()),
            server_id: Set(LOCAL_SERVER.into()),
            kind: Set(ServiceKind::Template),
            name: Set("Kuma".into()),
            slug: Set("kuma".into()),
            settings: Set(podnest_db::values::Json(json!({}))),
            ..Default::default()
        })
        .await;
        let refused = shop.refused(&shop.team.owner, DuplicateService::new(&id, "x")).await;
        assert!(refused.1.contains("one-click"), "{refused:?}");
        let copy = DuplicateProject::new(&shop.project, "x");
        let said = preview(&shop.cx, &shop.team.owner, copy).await.unwrap().warnings.join(" ");
        assert!(said.contains("\"Kuma\" is not copied"), "{said}");
    })
    .await;
}

#[tokio::test]
async fn an_app_moves_to_another_environment_and_back() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        let before = shop.services(&shop.production).await[0].clone();
        let (_, event) = shop.go(move_to(&shop.app, &staging)).await;
        let after = shop.services(&staging).await[0].clone();
        assert_eq!(after, services::Model { environment_id: staging.clone(), ..before });
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        let wanted = json!({ "handler": MOVED, "service_id": shop.app });
        let job = jobs.iter().find(|job| job.payload.0 == wanted).expect("a job");
        assert_eq!(job.group_key, Some(crate::areas::deploys::switch_group(&shop.app)));

        let owner = &shop.team.owner;
        assert_eq!(shop.refused(owner, move_to(&shop.app, &staging)).await.0, "conflict");
        undo(&shop.cx, owner, &event).await.unwrap();
        assert_eq!(shop.services(&shop.production).await[0].id, shop.app);
    })
    .await;
}

#[tokio::test]
async fn an_app_with_storage_stays_also_if_it_is_in_the_bin() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        shop.insert(volumes::ActiveModel {
            id: Set(new_id("vol")),
            service_id: Set(shop.app.clone()),
            name: Set("files".into()),
            mount_path: Set("/files".into()),
            kind: Set(VolumeKind::Volume),
            deleted_at: Set(Some(1)),
            ..Default::default()
        })
        .await;
        let refused = shop.refused(&shop.team.owner, move_to(&shop.app, &staging)).await;
        assert!(refused.1.contains("storage"), "{refused:?}");
    })
    .await;
}

#[tokio::test]
async fn what_cannot_move_is_refused() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        let owner = &shop.team.owner;
        let refused = shop.refused(owner, move_to(&shop.database, &staging)).await;
        assert_eq!((refused.0, refused.1.contains("backup")), ("conflict", true));

        let deploy = shop.go(CreateDeploy::new(&shop.app, None)).await.0.id;
        let refused = shop.refused(owner, move_to(&shop.app, &staging)).await;
        assert!(refused.1.contains("deploy"), "{refused:?}");
        let tx = db.begin_write().await.unwrap();
        let row = deploys::ActiveModel {
            id: Set(deploy),
            state: Set(DeployState::Ready),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        shop.insert(previews::ActiveModel {
            id: Set(new_id("prv")),
            service_id: Set(shop.app.clone()),
            environment_id: Set(staging.clone()),
            pull_request: Set(7),
            branch: Set("feature".into()),
            closed_at: Set(None),
        })
        .await;
        let refused = shop.refused(owner, move_to(&shop.app, &staging)).await;
        assert!(refused.1.contains("previews"), "{refused:?}");
    })
    .await;
}

#[tokio::test]
async fn an_ai_waits_for_a_person() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let waits = |outcome: Outcome<Ref>| matches!(outcome, Outcome::Waiting { .. });
        let cx = &shop.cx;
        assert!(waits(run(cx, &ai, DuplicateProject::new(&shop.project, "x")).await.unwrap()));
        let copy = DuplicateEnvironment::new(&shop.production, "x");
        assert!(waits(run(cx, &ai, copy).await.unwrap()));
        assert!(waits(run(cx, &ai, DuplicateService::new(&shop.app, "x")).await.unwrap()));
        assert!(waits(run(cx, &ai, move_to(&shop.app, &staging)).await.unwrap()));
        // What the record keeps has no values.
        let records = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(records.iter().all(|record| {
            let all = [&record.before, &record.after];
            !all.iter().any(|one| {
                one.as_ref().is_some_and(|one| one.0.to_string().contains("correct-horse"))
            })
        }));
    })
    .await;
}

/// Makes someone Admin of staging, with a role of the team's own in production.
async fn grant(shop: &Shop, actor: &Actor, staging: &str, permissions: &[&str]) {
    shop.only(actor, ROLE_ADMIN, &shop.project, Some(staging)).await;
    let id = new_id("role");
    shop.insert(roles::ActiveModel {
        id: Set(id.clone()),
        team_id: Set(Some(shop.team.id.clone())),
        name: Set(id.clone()),
        permissions: Set(podnest_db::values::Json(json!(permissions))),
        built_in: Set(false),
    })
    .await;
    shop.insert(members::ActiveModel {
        id: Set(new_id("mbr")),
        team_id: Set(shop.team.id.clone()),
        user_id: Set(actor.id.clone()),
        role_id: Set(id),
        project_id: Set(Some(shop.project.clone())),
        environment_id: Set(Some(shop.production.clone())),
    })
    .await;
}

#[tokio::test]
async fn a_copy_with_private_submodules_needs_the_right_to_use_their_connection() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        let admin = &shop.team.admin;
        grant(&shop, admin, &staging, &["services.*", "env_vars.*"]).await;
        let app = shop.new_app(&shop.production, "Books").await;
        let copy = || {
            let mut copy = DuplicateService::new(&app, "mine");
            copy.environment_id = Some(staging.clone());
            copy
        };
        run(&shop.cx, admin, copy()).await.unwrap();
        let named = json!([{ "repo": "acme/payroll", "connection_id": "con_code" }]);
        let tx = db.begin_write().await.unwrap();
        services::ActiveModel {
            id: Set(app.clone()),
            settings: Set(Json(json!({ "submodules": named }))),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(shop.refused(admin, copy()).await.0, "forbidden");
        assert_eq!(shop.refused(admin, move_to(&app, &staging)).await.0, "forbidden");
        shop.go(copy()).await;
    })
    .await;
}

#[tokio::test]
async fn secrets_need_a_permission_of_their_own() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        let admin = &shop.team.admin;
        let copy = |id: &str| {
            let mut copy = DuplicateService::new(id, "mine");
            copy.environment_id = Some(staging.clone());
            copy
        };
        grant(&shop, admin, &staging, &["services.*"]).await;
        assert_eq!(shop.refused(admin, copy(&shop.app)).await.0, "forbidden");
        assert_eq!(shop.refused(admin, move_to(&shop.app, &staging)).await.0, "forbidden");
        grant(&shop, admin, &staging, &["services.*", "env_vars.*"]).await;
        // A config file can hold a password, and whoever may change it in the copy can read it.
        let mail = shop.new_app(&shop.production, "Mail").await;
        run(&shop.cx, admin, copy(&mail)).await.unwrap();
        let text = Secret::from("hunter2");
        shop.go(CreateFile::new(&mail, "Settings", "/etc/mail", text)).await;
        assert_eq!(shop.refused(admin, copy(&mail)).await.0, "forbidden");
        grant(&shop, admin, &staging, &["services.*", "env_vars.*", "volumes.*"]).await;
        run(&shop.cx, admin, copy(&mail)).await.unwrap();
        // The copy of a database has the password of its original.
        assert_eq!(shop.refused(admin, copy(&shop.database)).await.0, "forbidden");
        run(&shop.cx, admin, move_to(&shop.app, &staging)).await.unwrap();
        grant(&shop, admin, &staging, &["services.*", "env_vars.*", "databases.*"]).await;
        run(&shop.cx, admin, copy(&shop.database)).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_look_names_the_env_vars_that_stay() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let staging = shop.staging().await;
        let mut there = DuplicateService::new(&shop.app, "mine");
        there.environment_id = Some(staging);
        let here = DuplicateService::new(&shop.app, "mine");
        let (cx, owner) = (&shop.cx, &shop.team.owner);
        let warned = |change: Change| change.warnings.iter().any(|text| text.contains("stay as"));
        let whole = DuplicateEnvironment::new(&shop.production, "two");
        assert!(warned(preview(cx, owner, whole).await.unwrap()));
        assert!(warned(preview(cx, owner, there).await.unwrap()));
        assert!(!warned(preview(cx, owner, here).await.unwrap()));
    })
    .await;
}

/// Saves a setting without its action, such as one that needs a real connection.
async fn save_setting(shop: &Shop, key: &str, value: serde_json::Value) {
    shop.insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("{key}:{}", shop.app)),
        value: Set(Some(Json(value))),
        ..Default::default()
    })
    .await;
}

#[tokio::test]
async fn a_copy_keeps_how_its_app_is_deployed_and_watched() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let service_id = || shop.app.clone();
        let quiet = QuietTime { days: vec![5], from: "17:00".into(), until: "09:00".into() };
        let times = DeployTimes { time_zone: "Asia/Kolkata".into(), quiet: vec![quiet] };
        let watched = Watched { alert_mb: Some(500), stop_app: true };
        shop.go(SetDeployTimes { service_id: service_id(), times: Some(times.clone()) }).await;
        shop.go(SetGitPoll { service_id: service_id(), every_minutes: Some(5) }).await;
        shop.go(SetSelfHeal { service_id: service_id(), on: true }).await;
        shop.go(WatchDisk { service_id: service_id(), watched: Some(watched) }).await;
        // What was seen of the original says nothing about its copy.
        save_setting(&shop, "disk_measured", json!({ "container_bytes": 7 })).await;
        save_setting(&shop, "self_heal_seen", json!(Seen::new("dep_1"))).await;
        let looked =
            Looked { at: 1, place: "x".into(), seen: Some("a".into()), fails: 0, problem: None };
        save_setting(&shop, "git_polls_looked", json!(looked)).await;

        let copy = DuplicateProject::new(&shop.project, "Copy");
        let said = preview(&shop.cx, &shop.team.owner, copy).await.unwrap().warnings.join(" ");
        assert!(!said.contains("are off in the copy"), "{said}");
        let project = shop.go(DuplicateProject::new(&shop.project, "Copy")).await.0.id;
        let environment = shop.environments(&project).await[0].id.clone();
        let services = shop.services(&environment).await;
        let id = &*services.iter().find(|one| one.kind == ServiceKind::App).unwrap().id;
        let db = db.read();
        assert_eq!(deploy_times::times(db, id).await.unwrap(), Some(times));
        assert_eq!(git_polls::rule(db, id).await.unwrap(), Some(5));
        assert!(self_heal::is_on(db, id).await.unwrap());
        assert_eq!(disk::of(db, id).await.unwrap(), Some(watched));
        assert_eq!(disk::measured(db, id).await.unwrap(), None);
        assert_eq!(self_heal::seen(db, id).await.unwrap(), None);
        assert_eq!(git_polls::last(db, id).await.unwrap(), None);

        // An app without them gets none.
        let plain = shop.new_app(&shop.production, "plain").await;
        let id = &*shop.go(DuplicateService::new(&plain, "plain two")).await.0.id;
        assert_eq!(deploy_times::times(db, id).await.unwrap(), None);
        assert_eq!(git_polls::rule(db, id).await.unwrap(), None);
        assert!(!self_heal::is_on(db, id).await.unwrap());
        assert_eq!(disk::of(db, id).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn a_look_names_what_is_off_in_the_copy() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let look = async || {
            let copy = DuplicateService::new(&shop.app, "copy");
            preview(&shop.cx, &shop.team.owner, copy).await.unwrap().warnings.join(" ")
        };
        let said = look().await;
        assert!(!said.contains("are off in the copy"), "{said}");
        let keep = json!({ "on": false, "days": 7, "since": 0 });
        save_setting(&shop, "old_logs", keep).await;
        // It was on once. Now there is nothing to say.
        let said = look().await;
        assert!(!said.contains("are off in the copy"), "{said}");

        save_setting(&shop, "app_sleep", json!({ "after_minutes": 30, "since_ms": 1 })).await;
        save_setting(&shop, "log_export", json!({ "con_1": 1 })).await;
        save_setting(&shop, "request_logs", json!(true)).await;
        save_setting(&shop, "previews_on", json!(true)).await;
        let updates = json!({ "mode": "tell", "hour": null, "time_zone": null });
        save_setting(&shop, "image_updates", updates).await;
        let said = look().await;
        let words =
            ["\"shop\"", "sleep", "its log to other places", "request log", "previews", "image"];
        for word in words {
            assert!(said.contains(word), "{word}: {said}");
        }
        assert!(!said.contains("keeping older logs"), "{said}");
        let copy = shop.go(DuplicateService::new(&shop.app, "copy")).await.0.id;
        let rows = settings::Entity::find().filter(settings::Column::Key.ends_with(&copy));
        assert_eq!(rows.all(db.read()).await.unwrap(), []);
    })
    .await;
}

#[tokio::test]
async fn a_copy_that_looks_for_commits_needs_the_right_to_deploy() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let staging = shop.staging().await;
        // The admin's role there is for staging only.
        let app = shop.app.clone();
        let admin = &shop.team.admin;
        grant(&shop, admin, &staging, &["services.*", "env_vars.*"]).await;
        run(&shop.cx, admin, DuplicateService::new(&app, "one")).await.unwrap();
        shop.go(SetGitPoll { service_id: app.clone(), every_minutes: Some(5) }).await;
        let refused = shop.refused(admin, DuplicateService::new(&app, "two")).await;
        assert_eq!(refused.0, "forbidden");
        grant(&shop, admin, &staging, &["services.*", "env_vars.*", "deploys.create"]).await;
        run(&shop.cx, admin, DuplicateService::new(&app, "two")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_copy_can_go_to_another_server() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let other = Team::add(&shop.cx, "other").await;
        for (id, team, roles) in [
            ("srv_paris", &shop.team.id, json!(["run"])),
            ("srv_builds", &shop.team.id, json!(["build"])),
            ("srv_theirs", &other.id, json!(["run"])),
        ] {
            shop.insert(servers::ActiveModel {
                id: Set(id.into()),
                team_id: Set(Some(team.clone())),
                name: Set(id.into()),
                kind: Set(ServerKind::Ssh),
                roles: Set(Json(roles)),
                status: Set("ready".into()),
                ..Default::default()
            })
            .await;
        }
        let parts = [("DB_URL", DatabasePart::Url)];
        shop.go(ConnectDatabase::new(&shop.app, &shop.database, parts)).await;
        let to = |service: &str, server: &str| {
            let mut copy = DuplicateService::new(service, "copy");
            copy.server_id = Some(server.into());
            copy
        };
        let owner = &shop.team.owner;
        assert_eq!(shop.refused(owner, to(&shop.app, "srv_theirs")).await.0, "not_found");
        assert_eq!(shop.refused(owner, to(&shop.app, "srv_gone")).await.0, "not_found");
        let refused = shop.refused(owner, to(&shop.app, "srv_builds")).await;
        assert!(refused.1.contains("only builds"), "{refused:?}");

        // What it cannot have there is said before.
        let change = crate::preview(&shop.cx, owner, to(&shop.app, "srv_paris")).await.unwrap();
        let said = change.warnings.join(" ");
        assert_eq!(change.after["server"], "srv_paris");
        assert!(said.contains("not get DB_URL, because the database stays on its"), "{said}");
        assert!(said.contains("by its name: db, shop."), "{said}");
        let (copy, event) = shop.go(to(&shop.app, "srv_paris")).await;
        let row = shop.service(&copy.id).await;
        assert_eq!(row.server_id, "srv_paris");
        let vars = env_vars::Entity::find().filter(env_vars::Column::ScopeId.eq(&copy.id));
        let vars = vars.all(db.read()).await.unwrap();
        assert!(vars.iter().all(|var| var.database_id.is_none()) && !vars.is_empty());
        undo(&shop.cx, owner, &event).await.unwrap();

        // The job that makes the database goes there too.
        let copy = shop.go(to(&shop.database, "srv_paris")).await.0.id;
        assert_eq!(shop.service(&copy).await.server_id, "srv_paris");
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        let of_copy = |job: &&jobs::Model| job.payload.0.to_string().contains(&copy);
        let places: Vec<_> = jobs.iter().filter(of_copy).map(|job| &*job.server_id).collect();
        assert_eq!(places, ["srv_paris"]);

        // The same server by its name is no change.
        let same = to(&shop.app, LOCAL_SERVER);
        let change = crate::preview(&shop.cx, owner, same).await.unwrap();
        assert!(!change.warnings.join(" ").contains("DB_URL"));
        let copy = shop.go(to(&shop.app, LOCAL_SERVER)).await.0.id;
        assert_eq!(shop.service(&copy).await.server_id, LOCAL_SERVER);
    })
    .await;
}

/// The Owner agreed to the code of one app, not to what a copy of it may become.
#[tokio::test]
async fn a_copy_never_gets_the_servers_own_network() {
    use crate::areas::{
        host_network::{self, ChangeHostNetwork},
        services::ChangeService,
    };
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let mut fits = ChangeService::new(&shop.app);
        fits.settings =
            [("reach".to_owned(), json!("nobody")), ("stop_first".to_owned(), json!(true))].into();
        shop.go(fits).await;
        shop.go(ChangeHostNetwork { service_id: shop.app.clone(), on: true }).await;

        // Also when the Owner copies it: it is switched on for each app by itself.
        shop.go(DuplicateService::new(&shop.app, "second")).await;
        shop.go(DuplicateEnvironment::new(&shop.production, "test")).await;
        let project = shop.go(DuplicateProject::new(&shop.project, "Shop 2")).await.0.id;
        let (mut with, mut apps) = (Vec::new(), 0);
        for project in [&shop.project, &project] {
            for environment in shop.environments(project).await {
                for service in shop.services(&environment.id).await {
                    apps += usize::from(service.kind == ServiceKind::App);
                    if host_network::may_be_there(db.read(), &service.id).await.unwrap() {
                        with.push(service.id);
                    }
                }
            }
        }
        // The app, its copy, both again in "test", and all four in the second project.
        assert_eq!((with, apps), (vec![shop.app.clone()], 8));
    })
    .await;
}
