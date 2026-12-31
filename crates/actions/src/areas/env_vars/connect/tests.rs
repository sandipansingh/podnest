use podnest_db::{
    entities::{deploys, env_vars},
    kinds::ServiceKind,
    sea_orm::QueryOrder,
    testing::both,
};

use super::{
    super::tests::{Shop, done},
    *,
};
use crate::{
    Actor,
    areas::{
        copies::{ChangeEnvironment, DuplicateEnvironment, DuplicateService},
        databases::{
            CreateDatabase, DeleteDatabase, NewDatabase, RestoreDatabase, SetPassword, connected,
            read_part,
        },
        deploys::{CreateDeploy, hidden_of_deploy, open_env},
        env_vars::{ChangeEnvVar, CreateEnvVar, DeleteEnvVar, open},
        environments::CreateEnvironment,
    },
    run,
    testing::Team,
    undo,
};

const PASSWORD: &str = "p@ss word-1";

async fn database(shop: &Shop, environment: &str, engine: &str, name: &str) -> String {
    let new = CreateDatabase::new(NewDatabase {
        environment_id: environment.into(),
        server_id: crate::LOCAL_SERVER.into(),
        name: name.into(),
        engine: engine.into(),
        password: Some(PASSWORD.into()),
        ..Default::default()
    });
    shop.go(new.unwrap()).await.0.id
}

fn part(database: &str, part: DatabasePart) -> FromDatabase {
    FromDatabase { database_id: database.into(), part }
}

fn whole(shop: &Shop, database: &str) -> ConnectDatabase {
    ConnectDatabase::new(&shop.app, database, [("DATABASE_URL", DatabasePart::Url)])
}

async fn vars(shop: &Shop) -> Vec<(String, Option<FromDatabase>, bool)> {
    env_vars::Entity::find()
        .order_by_asc(env_vars::Column::Name)
        .all(shop.db.read())
        .await
        .unwrap()
        .into_iter()
        .map(|var| (var.name.clone(), FromDatabase::of(&var), var.secret))
        .collect()
}

async fn value(shop: &Shop, from: &FromDatabase) -> Result<String> {
    let app = Found::find(shop.db.read(), &shop.app).await.unwrap().service;
    read_part(&shop.cx, &app, from).await.map(|value| value.expose().to_owned())
}

async fn refused(shop: &Shop, actor: &Actor, action: impl Action) -> &'static str {
    shop.refused(actor, action).await.0
}

#[tokio::test]
async fn one_step_gives_an_app_the_address_and_undo_takes_it_away() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        let connect = ConnectDatabase::new(
            &shop.app,
            &id,
            [("DATABASE_URL", DatabasePart::Url), ("PGHOST", DatabasePart::Host)],
        );
        let event = shop.go(connect).await.1;
        let both = vec![
            ("DATABASE_URL".to_owned(), Some(part(&id, DatabasePart::Url)), true),
            // A name that every log is full of must stay readable there.
            ("PGHOST".to_owned(), Some(part(&id, DatabasePart::Host)), false),
        ];
        assert_eq!(vars(&shop).await, both);
        let apps = connected(shop.db.read(), &id).await.unwrap();
        assert_eq!((apps.len(), &*apps[0].app), (1, "Site"));
        assert_eq!(apps[0].env_vars, ["DATABASE_URL", "PGHOST"]);

        let event = done(undo(&shop.cx, &shop.team.owner, &event).await).1;
        assert_eq!(vars(&shop).await, []);
        assert!(connected(shop.db.read(), &id).await.unwrap().is_empty());
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(vars(&shop).await, both);

        let event = shop.go(DisconnectDatabase::new(&shop.app, &id)).await.1;
        assert_eq!(vars(&shop).await, []);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(vars(&shop).await, both);
        shop.go(DisconnectDatabase::new(&shop.app, &id)).await;
        let owner = &shop.team.owner;
        assert_eq!(
            refused(&shop, owner, DisconnectDatabase::new(&shop.app, &id)).await,
            "conflict"
        );
    })
    .await;
}

#[tokio::test]
async fn every_part_is_the_one_an_app_needs() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        let of = async |id: &str, wanted| value(&shop, &part(id, wanted)).await;
        let url = "postgres://app:p%40ss%20word%2D1@shop-db:5432/app";
        assert_eq!(of(&id, DatabasePart::Url).await.unwrap(), url);
        assert_eq!(of(&id, DatabasePart::Host).await.unwrap(), "shop-db");
        assert_eq!(of(&id, DatabasePart::Port).await.unwrap(), "5432");
        assert_eq!(of(&id, DatabasePart::Username).await.unwrap(), "app");
        assert_eq!(of(&id, DatabasePart::Password).await.unwrap(), PASSWORD);
        assert_eq!(of(&id, DatabasePart::Name).await.unwrap(), "app");

        // From the moment on when somebody changes it.
        shop.go(SetPassword::new(&id, Some("another-one-2".into())).unwrap()).await;
        assert_eq!(of(&id, DatabasePart::Password).await.unwrap(), "another-one-2");

        // Its address holds a token, and its password alone opens nothing.
        let token = database(&shop, &shop.environment, "libsql", "Edge").await;
        assert!(of(&token, DatabasePart::Url).await.unwrap().contains("authToken="));
        assert_eq!(of(&token, DatabasePart::Password).await.unwrap_err().code(), "invalid");
        let owner = &shop.team.owner;
        let wrong = [("TOKEN", DatabasePart::Password)];
        let wrong = ConnectDatabase::new(&shop.app, &token, wrong);
        assert_eq!(refused(&shop, owner, wrong).await, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_deploy_knows_which_database_has_the_value() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        shop.go(whole(&shop, &id)).await;
        let var = env_vars::Entity::find().one(shop.db.read()).await.unwrap().unwrap();
        assert!(open(&shop.cx, &var).unwrap().is_none());
        let deploy = shop.go(CreateDeploy::new(&shop.app, None)).await.0.id;
        let row = deploys::Entity::find_by_id(&deploy).one(shop.db.read()).await.unwrap();
        let env = open_env(&shop.cx, &row.unwrap()).unwrap();
        assert_eq!(env["DATABASE_URL"].database, Some(part(&id, DatabasePart::Url)));
        assert!(env["DATABASE_URL"].value.expose().is_empty());
        assert!(!env["DATABASE_URL"].build_time);
        hidden_of_deploy(&shop.cx, &deploy).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn only_who_may_change_the_database_can_connect_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let member = &shop.team.member;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        let one = || CreateEnvVar::from_database(&shop.app, "ONE", part(&id, DatabasePart::Host));
        let plain = CreateEnvVar::new(ScopeType::Service, &shop.app, "OLD", "one".into());
        let plain = shop.go(plain).await.0.id;
        let change = || {
            let mut change = ChangeEnvVar::new(&plain);
            change.database = Some(part(&id, DatabasePart::Password));
            change
        };
        let all_else = [
            "projects.*",
            "environments.*",
            "services.*",
            "env_vars.*",
            "deploys.*",
            "databases.read",
        ];
        shop.grant(member, None, &all_else).await;
        assert_eq!(refused(&shop, member, whole(&shop, &id)).await, "forbidden");
        assert_eq!(refused(&shop, member, one()).await, "forbidden");
        assert_eq!(refused(&shop, member, change()).await, "forbidden");

        // Nor can they take it along in a copy that is their own.
        shop.go(whole(&shop, &id)).await;
        let copy = |name: &str| DuplicateService::new(&shop.app, name);
        assert_eq!(refused(&shop, member, copy("copy")).await, "forbidden");
        let copies = DuplicateEnvironment::new(&shop.environment, "copy");
        assert_eq!(refused(&shop, member, copies).await, "forbidden");
        // Or get it back after somebody took it away from the app.
        let event = shop.go(DisconnectDatabase::new(&shop.app, &id)).await.1;
        let back = undo(&shop.cx, member, &event).await;
        assert_eq!(back.err().map(|error| error.code()), Some("forbidden"));

        // The right to the database alone does not reach into the app.
        shop.grant(member, None, &["databases.*", "env_vars.read"]).await;
        assert_eq!(refused(&shop, member, whole(&shop, &id)).await, "forbidden");

        shop.grant(member, None, &[&all_else[..], &["databases.update"]].concat()).await;
        done(run(&shop.cx, member, whole(&shop, &id)).await);
        done(run(&shop.cx, member, one()).await);
        done(run(&shop.cx, member, change()).await);
        done(run(&shop.cx, member, copy("copy")).await);
    })
    .await;
}

#[tokio::test]
async fn only_a_database_of_the_same_environment_can_be_connected() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let staging = shop.go(CreateEnvironment::new(&shop.project, "staging")).await.0.id;
        let there = database(&shop, &staging, "postgres", "There").await;
        assert_eq!(refused(&shop, owner, whole(&shop, &there)).await, "conflict");
        let one = CreateEnvVar::from_database(&shop.app, "A", part(&there, DatabasePart::Url));
        assert_eq!(refused(&shop, owner, one).await, "conflict");
        assert!(value(&shop, &part(&there, DatabasePart::Url)).await.is_err());

        let other = Team::add(&shop.cx, "other").await;
        let id = database(&shop, &shop.environment, "postgres", "Here").await;
        assert_eq!(refused(&shop, &other.owner, whole(&shop, &id)).await, "not_found");
        assert_eq!(refused(&shop, owner, whole(&shop, "svc_none")).await, "not_found");
        assert_eq!(refused(&shop, owner, whole(&shop, &shop.app)).await, "not_found");

        // Everything in the environment would get it, and only one app was meant.
        let mut wide = CreateEnvVar::from_database(&shop.app, "A", part(&id, DatabasePart::Url));
        wide.scope_type = ScopeType::Environment;
        wide.scope_id = shop.environment.clone();
        assert_eq!(refused(&shop, owner, wide).await, "conflict");
        let on_itself = ConnectDatabase::new(&id, &id, [("A", DatabasePart::Url)]);
        assert_eq!(refused(&shop, owner, on_itself).await, "conflict");

        // Apps open this one themselves, so it has no address.
        let file = database(&shop, &shop.environment, "sqlite", "File").await;
        assert_eq!(refused(&shop, owner, whole(&shop, &file)).await, "conflict");
    })
    .await;
}

#[tokio::test]
async fn what_a_person_fills_in_is_checked() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        let with = |names: &[&str]| {
            let names = names.iter().map(|name| (*name, DatabasePart::Url));
            ConnectDatabase::new(&shop.app, &id, names.collect::<Vec<_>>())
        };
        for wrong in [&[][..], &["1A"], &["A B"], &["A", "A"]] {
            assert_eq!(refused(&shop, owner, with(wrong)).await, "invalid", "{wrong:?}");
        }
        shop.go(CreateEnvVar::new(ScopeType::Service, &shop.app, "A", "mine".into())).await;
        assert_eq!(refused(&shop, owner, with(&["B", "A"])).await, "conflict");
        assert_eq!(vars(&shop).await.len(), 1);

        let mut open = CreateEnvVar::from_database(&shop.app, "C", part(&id, DatabasePart::Url));
        open.secret = false;
        assert_eq!(refused(&shop, owner, open).await, "invalid");
        let mut typed = CreateEnvVar::from_database(&shop.app, "C", part(&id, DatabasePart::Url));
        typed.value = "x".into();
        assert_eq!(refused(&shop, owner, typed).await, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_value_and_a_database_take_each_others_place() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        let from = part(&id, DatabasePart::Password);
        let new = CreateEnvVar::new(ScopeType::Service, &shop.app, "PASS", "typed".into());
        let var = shop.go(new).await.0.id;
        let now = async || {
            let var = shop.var(&var).await;
            let value = open(&shop.cx, &var).unwrap().map(|value| value.expose().to_owned());
            (value, FromDatabase::of(&var))
        };
        let mut change = ChangeEnvVar::new(&var);
        change.database = Some(from.clone());
        let event = shop.go(change).await.1;
        assert_eq!(now().await, (None, Some(from.clone())));
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(now().await, (Some("typed".into()), None));

        let mut change = ChangeEnvVar::new(&var);
        change.database = Some(from.clone());
        shop.go(change).await;
        let mut change = ChangeEnvVar::new(&var);
        change.value = Some("again".into());
        let event = shop.go(change).await.1;
        assert_eq!(now().await, (Some("again".into()), None));
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(now().await, (None, Some(from.clone())));
        // Showing it needs a value of its own.
        let mut change = ChangeEnvVar::new(&var);
        change.secret = Some(false);
        assert_eq!(refused(&shop, &shop.team.owner, change).await, "invalid");

        let event = shop.go(DeleteEnvVar { id: var.clone() }).await.1;
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(now().await, (None, Some(from)));
    })
    .await;
}

#[tokio::test]
async fn a_copy_uses_the_copied_database_or_none() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        shop.go(whole(&shop, &id)).await;
        let of = async |app: &str| {
            let var = env_vars::Entity::find()
                .filter(env_vars::Column::ScopeId.eq(app))
                .one(shop.db.read())
                .await
                .unwrap();
            var.and_then(|var| FromDatabase::of(&var)).map(|from| from.database_id)
        };
        let of_kind = async |environment: &str, kind: ServiceKind| {
            services::Entity::find()
                .filter(services::Column::EnvironmentId.eq(environment))
                .filter(services::Column::Kind.eq(kind))
                .one(shop.db.read())
                .await
                .unwrap()
                .unwrap()
                .id
        };

        // Beside the original, it uses the same one.
        let copy = shop.go(DuplicateService::new(&shop.app, "beside")).await.0.id;
        assert_eq!(of(&copy).await.as_ref(), Some(&id));
        shop.go(crate::areas::services::DeleteService { id: copy }).await;

        let staging = shop.go(DuplicateEnvironment::new(&shop.environment, "staging")).await.0.id;
        let app = of_kind(&staging, ServiceKind::App).await;
        let copied = of_kind(&staging, ServiceKind::Database).await;
        assert_ne!(copied, id);
        assert_eq!(of(&app).await, Some(copied));

        // The database stays where it is, so the copy cannot have it.
        let away = shop.go(CreateEnvironment::new(&shop.project, "away")).await.0.id;
        let mut copy = DuplicateService::new(&shop.app, "alone");
        copy.environment_id = Some(away);
        let tx = shop.db.begin_write().await.unwrap();
        let change = copy.preview(&tx).await.unwrap();
        assert!(change.warnings.join(" ").contains("does not get DATABASE_URL"));
        drop(tx);
        let copy = shop.go(copy).await.0.id;
        assert_eq!(of(&copy).await, None);
        let left = env_vars::Entity::find().filter(env_vars::Column::ScopeId.eq(copy));
        assert!(left.one(shop.db.read()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn an_app_does_not_leave_its_database_behind() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        shop.go(whole(&shop, &id)).await;
        let staging = shop.go(CreateEnvironment::new(&shop.project, "staging")).await.0.id;
        let go =
            || ChangeEnvironment { service_id: shop.app.clone(), environment_id: staging.clone() };
        let (code, message) = shop.refused(&shop.team.owner, go()).await;
        assert_eq!(code, "conflict");
        assert!(message.contains("Shop DB"), "{message}");
        shop.go(DisconnectDatabase::new(&shop.app, &id)).await;
        shop.go(go()).await;
    })
    .await;
}

#[tokio::test]
async fn who_changes_a_database_hears_which_apps_use_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        shop.go(whole(&shop, &id)).await;
        let tx = shop.db.begin_write().await.unwrap();
        let password = SetPassword::new(&id, None).unwrap().preview(&tx).await.unwrap();
        assert!(password.warnings.join(" ").contains("Site"));
        let delete = DeleteDatabase { id: id.clone() }.preview(&tx).await.unwrap();
        assert!(delete.warnings.join(" ").contains("Site"));
        drop(tx);

        let from = part(&id, DatabasePart::Url);
        shop.go(DeleteDatabase { id: id.clone() }).await;
        let error = value(&shop, &from).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        // It can still be taken away from the app.
        let event = shop.go(DisconnectDatabase::new(&shop.app, &id)).await.1;
        assert!(undo(&shop.cx, &shop.team.owner, &event).await.is_err());
        shop.go(RestoreDatabase { id: id.clone() }).await;
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        value(&shop, &from).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_app_on_another_server_cannot_reach_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        let tx = shop.db.begin_write().await.unwrap();
        let row = services::ActiveModel {
            id: Set(id.clone()),
            server_id: Set("srv_other".into()),
            ..Default::default()
        };
        podnest_db::entities::servers::Entity::insert(podnest_db::entities::servers::ActiveModel {
            id: Set("srv_other".into()),
            name: Set("other".into()),
            kind: Set(podnest_db::kinds::ServerKind::Ssh),
            roles: Set(podnest_db::values::Json(json!([]))),
            builds_at_once: Set(1),
            status: Set("ok".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(refused(&shop, &shop.team.owner, whole(&shop, &id)).await, "conflict");
        assert!(value(&shop, &part(&id, DatabasePart::Url)).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_one_click_service_or_a_database_gets_no_address() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = database(&shop, &shop.environment, "postgres", "Shop DB").await;
        let second = database(&shop, &shop.environment, "redis", "Cache").await;
        let connect = ConnectDatabase::new(&second, &id, [("A", DatabasePart::Url)]);
        assert_eq!(refused(&shop, &shop.team.owner, connect).await, "conflict");
    })
    .await;
}
