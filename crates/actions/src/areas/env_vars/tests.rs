//! Values that come from a secret store.

use podnest_db::{
    Db,
    entities::{deploys, env_vars, environments, members, roles},
    kinds::{ServiceKind, SourceKind},
    testing::both,
};

use super::*;
use crate::{
    Actor, LOCAL_SERVER, Outcome,
    areas::{
        connections::{CreateConnection, DeleteConnection},
        copies::{DuplicateEnvironment, DuplicateProject, DuplicateService},
        databases::{CreateDatabase, NewDatabase},
        deploys::{CreateDeploy, open_env},
        projects::CreateProject,
        services::{CreateService, SourceSpec},
    },
    run,
    testing::Team,
    undo,
};

const PATH: &str = "shop/production#API_KEY";

pub(super) struct Shop {
    pub db: Db,
    pub cx: Cx,
    pub team: Team,
    pub project: String,
    pub environment: String,
    pub app: String,
    pub vault: String,
}

impl Shop {
    pub async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db.clone()).await;
        let project = CreateProject::new(&team.id, "Shop");
        let project = done(run(&cx, &team.owner, project).await).0.id;
        let environment = environments::Entity::find().one(db.read()).await.unwrap().unwrap().id;
        let empty = String::new;
        let mut shop = Self { db, cx, team, project, environment, app: empty(), vault: empty() };
        let mut app = CreateService::new(&shop.environment, ServiceKind::App, "Site");
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some("https://git.example/site.git".into());
        app.source = Some(source);
        shop.app = shop.go(app).await.0.id;
        shop.vault = shop.connect(&shop.team, "vault").await;
        shop
    }

    async fn connect(&self, team: &Team, provider: &str) -> String {
        let kind = if provider == "vault" { ConnectionKind::Secrets } else { ConnectionKind::Git };
        let fields = [("url", "https://store.example.com"), ("token", "hunter2")];
        let fields = fields.map(|(name, value)| (name.to_owned(), Some(value.into())));
        let (id, provider) = (team.id.clone(), provider.to_owned());
        let new = CreateConnection::new(id, kind, provider.clone(), provider, fields.into());
        done(run(&self.cx, &team.owner, new).await).0.id
    }

    pub async fn go<A: Action>(&self, action: A) -> (A::Output, String) {
        done(run(&self.cx, &self.team.owner, action).await)
    }

    pub async fn refused<A: Action>(&self, actor: &Actor, action: A) -> (&'static str, String) {
        let error = run(&self.cx, actor, action).await.err().expect("it was done");
        (error.code(), error.public_message())
    }

    fn from(&self, connection_id: &str) -> CreateEnvVar {
        let store = FromStore { connection_id: connection_id.into(), path: PATH.into() };
        CreateEnvVar::from_store(ScopeType::Service, &self.app, "API_KEY", store)
    }

    pub async fn var(&self, id: &str) -> env_vars::Model {
        env_vars::Entity::find_by_id(id).one(self.db.read()).await.unwrap().unwrap()
    }

    /// Gives a person these permissions, in the whole team or in only the project.
    pub async fn grant(&self, actor: &Actor, project: Option<&str>, permissions: &[&str]) {
        let tx = self.db.begin_write().await.unwrap();
        members::Entity::delete_many()
            .filter(members::Column::UserId.eq(&actor.id))
            .filter(members::Column::ProjectId.is_null())
            .exec(&*tx)
            .await
            .unwrap();
        let role = new_id("role");
        roles::Entity::insert(roles::ActiveModel {
            id: Set(role.clone()),
            team_id: Set(Some(self.team.id.clone())),
            name: Set(role.clone()),
            permissions: Set(podnest_db::values::Json(json!(permissions))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(self.team.id.clone()),
            user_id: Set(actor.id.clone()),
            role_id: Set(role),
            project_id: Set(project.map(Into::into)),
            environment_id: Set(None),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
}

pub(super) fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

#[test]
fn a_name_may_have_dots_and_dashes_but_not_at_the_start() {
    for name in ["A", "_a", "discovery.type", "my-app.Some_2"] {
        assert!(check_name(name).is_ok(), "{name}");
    }
    for name in ["", "2a", ".a", "-a", "a b", "a=b", "a$b", "a\nb", "ä", &"a".repeat(201)] {
        assert!(check_name(name).is_err(), "{name}");
    }
}

#[tokio::test]
async fn a_deploy_knows_where_the_value_is() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.go(shop.from(&shop.vault)).await.0.id;
        let var = shop.var(&id).await;
        assert!(var.secret);
        assert!(open(&shop.cx, &var).unwrap().is_none());
        let store = FromStore::of(&var).unwrap();
        assert_eq!((&store.connection_id, &*store.path), (&shop.vault, PATH));

        let deploy = shop.go(CreateDeploy::new(&shop.app, None)).await.0.id;
        let deploy = deploys::Entity::find_by_id(deploy).one(shop.db.read()).await.unwrap();
        let env = open_env(&shop.cx, &deploy.unwrap()).unwrap();
        assert_eq!(env["API_KEY"].store.as_ref(), Some(&store));
        assert!(env["API_KEY"].value.expose().is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_a_secret_store_of_the_same_team_can_be_named() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let other = Team::add(&shop.cx, "other").await;
        let theirs = shop.connect(&other, "vault").await;
        assert_eq!(shop.refused(owner, shop.from(&theirs)).await.0, "not_found");
        assert_eq!(shop.refused(owner, shop.from("con_none")).await.0, "not_found");
        let git = shop.connect(&shop.team, "gitea").await;
        assert_eq!(shop.refused(owner, shop.from(&git)).await.0, "invalid");

        let mut open = shop.from(&shop.vault);
        open.secret = false;
        assert_eq!(shop.refused(owner, open).await.0, "invalid");
        let mut both = shop.from(&shop.vault);
        both.value = "x".into();
        assert_eq!(shop.refused(owner, both).await.0, "invalid");
        for path in ["", " ", "a\nb"] {
            let mut bad = shop.from(&shop.vault);
            bad.store.as_mut().unwrap().path = path.into();
            assert_eq!(shop.refused(owner, bad).await.0, "invalid", "{path:?}");
        }

        // Nobody would fill it in there.
        let database = CreateDatabase::new(NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name: "db".into(),
            engine: "postgres".into(),
            ..Default::default()
        });
        let database = shop.go(database.unwrap()).await.0.id;
        let mut there = shop.from(&shop.vault);
        there.scope_id = database;
        assert_eq!(shop.refused(owner, there).await.0, "conflict");
    })
    .await;
}

#[tokio::test]
async fn it_takes_the_right_to_read_the_connection() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let member = &shop.team.member;
        let plain = CreateEnvVar::new(ScopeType::Service, &shop.app, "OLD", "one".into());
        let plain = shop.go(plain).await.0.id;
        let to_store = || {
            let mut change = ChangeEnvVar::new(&plain);
            change.store = shop.from(&shop.vault).store;
            change
        };
        shop.go(shop.from(&shop.vault)).await;
        let copies = async |expected: &str| {
            let service = DuplicateService::new(&shop.app, format!("copy {expected}"));
            let environment = DuplicateEnvironment::new(&shop.environment, expected);
            let project = DuplicateProject::new(&shop.project, expected);
            let code = |error: Option<Error>| error.map_or("done", |error| error.code());
            assert_eq!(code(run(&shop.cx, member, service).await.err()), expected);
            assert_eq!(code(run(&shop.cx, member, environment).await.err()), expected);
            assert_eq!(code(run(&shop.cx, member, project).await.err()), expected);
        };

        let all_else = ["projects.*", "environments.*", "services.*", "env_vars.*", "deploys.*"];
        shop.grant(member, None, &all_else).await;
        let mut again = shop.from(&shop.vault);
        again.name = "SECOND".into();
        assert_eq!(shop.refused(member, again).await.0, "forbidden");
        assert_eq!(shop.refused(member, to_store()).await.0, "forbidden");
        copies("forbidden").await;
        // A connection belongs to the whole team, so rights in one project are not enough.
        shop.grant(member, Some(&shop.project), &["*"]).await;
        assert_eq!(shop.refused(member, to_store()).await.0, "forbidden");

        shop.grant(member, None, &[&all_else[..], &["connections.read"]].concat()).await;
        copies("done").await;
        done(run(&shop.cx, member, to_store()).await);
    })
    .await;
}

#[tokio::test]
async fn a_value_and_a_store_take_each_others_place() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.go(shop.from(&shop.vault)).await.0.id;
        let store = FromStore::of(&shop.var(&id).await);
        let value = async || {
            let var = shop.var(&id).await;
            open(&shop.cx, &var).unwrap().map(|value| value.expose().to_owned())
        };

        let mut change = ChangeEnvVar::new(&id);
        change.secret = Some(false);
        assert!(run(&shop.cx, &shop.team.owner, change).await.is_err());

        let mut change = ChangeEnvVar::new(&id);
        change.value = Some("typed".into());
        let event = shop.go(change).await.1;
        assert_eq!(value().await.as_deref(), Some("typed"));
        assert_eq!(FromStore::of(&shop.var(&id).await), None);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(FromStore::of(&shop.var(&id).await), store);

        let mut change = ChangeEnvVar::new(&id);
        change.build_time = Some(false);
        let event = shop.go(change).await.1;
        assert_eq!(FromStore::of(&shop.var(&id).await), store);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(FromStore::of(&shop.var(&id).await), store);

        let mut change = ChangeEnvVar::new(&id);
        change.value = Some("typed".into());
        shop.go(change).await;
        let mut change = ChangeEnvVar::new(&id);
        change.store = store.clone();
        let event = shop.go(change).await.1;
        assert_eq!(value().await, None);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(value().await.as_deref(), Some("typed"));
    })
    .await;
}

#[tokio::test]
async fn a_store_that_is_used_stays() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.go(shop.from(&shop.vault)).await.0.id;
        let store = FromStore::of(&shop.var(&id).await);
        let delete = || DeleteConnection { id: shop.vault.clone() };
        assert_eq!(shop.refused(&shop.team.owner, delete()).await.0, "conflict");
        let event = shop.go(DeleteEnvVar { id: id.clone() }).await.1;
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(FromStore::of(&shop.var(&id).await), store);
        shop.go(DeleteEnvVar { id }).await;
        shop.go(delete()).await;
    })
    .await;
}
