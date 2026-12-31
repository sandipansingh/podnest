use podnest_db::entities::{api_keys, databases, limits};

use super::*;
use crate::areas::{
    databases::{CreateDatabase, NewDatabase, SetPassword, read_part},
    env_vars::{DeleteEnvVar, FromDatabase},
};

const PASSWORD: &str = "p%41s's\"$w/@:#?";

impl Shop {
    /// A database beside the app, which its env vars lead to in every way.
    async fn with_data(db: podnest_db::Db) -> (Self, String) {
        let shop = Self::new(db).await;
        let id = shop.database("Shop db", "postgres", PASSWORD).await;
        let team = shop.team.id.clone();
        let url = "postgres://owner:p%2541s\'s%22$w%2F%40%3A%23%3F@shop-db:5432/app";
        shop.env(ScopeType::Service, &shop.app, "DATABASE_URL", url).await;
        shop.env(ScopeType::Service, &shop.app, "MODE", "live").await;
        shop.env(ScopeType::Project, &shop.project, "PGHOST", "shop-db").await;
        shop.env(ScopeType::Project, &shop.project, "OTHER", "same").await;
        shop.env(ScopeType::Team, &team, "PGPASSWORD", PASSWORD).await;
        shop.act(shop.rules(&id)).await;
        (shop, id)
    }

    fn rules(&self, database_id: &str) -> SetPreviewData {
        let keep = vec![" orders.state ".to_owned()];
        let data = HiddenData { database_id: database_id.into(), keep, hide: Vec::new() };
        SetPreviewData { service_id: self.app.clone(), data: Some(data) }
    }

    async fn database(&self, name: &str, engine: &str, password: &str) -> String {
        let app = services::Entity::find_by_id(&self.app).one(self.cx.db.read()).await.unwrap();
        let new = NewDatabase {
            environment_id: app.as_ref().unwrap().environment_id.clone(),
            server_id: app.unwrap().server_id,
            name: name.into(),
            engine: engine.into(),
            username: Some("owner".into()),
            password: Some(Secret::from(password)),
            ..Default::default()
        };
        self.act(CreateDatabase::new(new).unwrap()).await.id
    }

    async fn key(&self, permissions: &[&str]) -> Actor {
        let id = podnest_core::new_id("key");
        let tx = self.cx.db.begin_write().await.unwrap();
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.team.id.clone()),
            user_id: Set(self.team.owner.id.clone()),
            name: Set("small".into()),
            token_hash: Set(id.clone()),
            permissions: Set(podnest_db::values::Json(json!(permissions))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        Actor { kind: ActorKind::ApiKey, id, ip: None }
    }

    async fn copied(&self) -> Copied {
        let (_, details, _) = self.one().await;
        copied(self.cx.db.read(), &details.copy_id).await.unwrap().unwrap()
    }

    async fn service(&self, id: &str) -> services::Model {
        services::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }
}

#[tokio::test]
async fn a_preview_waits_for_its_own_data() {
    both(|db| async move {
        let (shop, real) = Shop::with_data(db).await;
        shop.hear(&pull(ONE)).await;
        let (row, details, copy) = shop.one().await;
        let copied = shop.copied().await;
        assert_eq!((copied.state, &copied.from.database_id), (DataState::Waiting, &real));
        assert_eq!(copied.from.keep, ["orders.state"]);
        let own = shop.service(copied.database_id.as_ref().unwrap()).await;
        assert_eq!(own.environment_id, row.environment_id);
        assert_ne!((&own.id, &*own.slug), (&real, "shop-db"));
        let jobs = shop.waiting(DATA).await;
        assert_eq!((jobs.len(), &jobs[0]["copy_id"]), (1, &json!(copy.id)));

        // Neither a push nor a person starts it.
        shop.hear(&pull(TWO)).await;
        assert_eq!(shop.waiting(DATA).await.len(), 1);
        assert!(shop.waiting("git.push").await.is_empty() && shop.deploys().await.is_empty());
        let deploy = CreateDeploy::new(&details.copy_id, None);
        let error = run(&shop.cx, &shop.team.owner, deploy).await.unwrap_err();
        assert!(error.public_message().contains("waits for its copy"), "{error}");

        data_done(&shop.cx, &copy.id, None).await.unwrap();
        assert_eq!(shop.copied().await.state, DataState::Ready);
        let [deploy] = shop.deploys().await.try_into().unwrap();
        assert_eq!(deploy.service_id, copy.id);
        let env: std::collections::BTreeMap<_, _> =
            shop.env_of(&deploy.id).await.into_iter().collect();
        assert_eq!((&*env["MODE"], &*env["OTHER"]), ("live", "same"));
        assert_eq!(env["PGHOST"], own.slug);
        let password = &env["PGPASSWORD"];
        let url = format!("postgres://owner:{password}@{}:5432/app", own.slug);
        assert_eq!((password.len(), &env["DATABASE_URL"]), (48, &url));

        // Once is enough. The next push is deployed like any other.
        let mut next = pull(ONE);
        next.commit = "3".repeat(40);
        shop.hear(&next).await;
        assert_eq!(shop.waiting("git.push").await.len(), 1);
        assert_eq!(shop.copied().await.database_id, Some(own.id.clone()));

        // Closing takes the data along, and opening again brings it back.
        next.open = false;
        shop.hear(&next).await;
        assert!(shop.service(&own.id).await.deleted_at.is_some());
        next.open = true;
        shop.hear(&next).await;
        assert!(shop.service(&own.id).await.deleted_at.is_none());
        assert_eq!(shop.copied().await.state, DataState::Ready);
    })
    .await;
}

#[tokio::test]
async fn without_its_data_a_preview_does_not_run() {
    both(|db| async move {
        let (shop, _) = Shop::with_data(db).await;
        shop.hear(&pull(ONE)).await;
        let (row, _, copy) = shop.one().await;
        let first = shop.copied().await.database_id.unwrap();
        let reason = Some("Not everything could be hidden.".to_owned());
        let finish_job = async || {
            let tx = shop.cx.db.begin_write().await.unwrap();
            jobs::Entity::delete_many().exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        finish_job().await;
        data_done(&shop.cx, &copy.id, reason.clone()).await.unwrap();
        // A late answer changes nothing.
        data_done(&shop.cx, &copy.id, None).await.unwrap();
        assert!(shop.deploys().await.is_empty());
        // Nothing is left of what was loaded.
        assert_eq!(shop.copied().await.database_id, None);
        assert!(shop.service(&first).await.deleted_at.is_some());
        let error = run(&shop.cx, &shop.team.owner, CreateDeploy::new(&copy.id, None)).await;
        let error = error.unwrap_err().public_message();
        assert!(error.contains("Not everything could be hidden."), "{error}");

        shop.act(RetryPreviewData { id: row.id.clone() }).await;
        assert_eq!(
            (shop.copied().await.state, shop.waiting(DATA).await.len()),
            (DataState::Waiting, 1)
        );
        let second = shop.service(&shop.copied().await.database_id.unwrap()).await;
        assert!(second.deleted_at.is_none());
        let vars = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeId.eq(&row.environment_id))
            .filter(env_vars::Column::Name.eq("PGHOST"));
        let var = vars.one(shop.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(
            crate::areas::env_vars::open(&shop.cx, &var).unwrap().unwrap().expose(),
            second.slug
        );
        let again = run(&shop.cx, &shop.team.owner, RetryPreviewData { id: row.id.clone() }).await;
        assert_eq!(again.unwrap_err().code(), "conflict");

        // The next push also tries again.
        finish_job().await;
        data_done(&shop.cx, &copy.id, reason).await.unwrap();
        shop.hear(&pull(TWO)).await;
        assert_eq!(
            (shop.copied().await.state, shop.waiting(DATA).await.len()),
            (DataState::Waiting, 1)
        );

        // Closing ends it.
        shop.act(ClosePreview { id: row.id, changed_at: None }).await;
        assert!(shop.waiting(DATA).await.is_empty());
        data_done(&shop.cx, &copy.id, None).await.unwrap();
        assert!(shop.deploys().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_fork_gets_no_data() {
    both(|db| async move {
        let (shop, _) = Shop::with_data(db).await;
        let before = databases::Entity::find().all(shop.cx.db.read()).await.unwrap().len();
        shop.hear(&Pull { from_fork: true, ..pull(ONE) }).await;
        let (_, details, _) = shop.one().await;
        assert_eq!(copied(shop.cx.db.read(), &details.copy_id).await.unwrap(), None);
        assert!(shop.waiting(DATA).await.is_empty());
        let after = databases::Entity::find().all(shop.cx.db.read()).await.unwrap().len();
        assert_eq!(before, after);
    })
    .await;
}

#[tokio::test]
async fn it_says_why_there_can_be_no_copy() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let redis = shop.database("Cache", "redis", "long enough").await;
        let refused = async |action| run(&shop.cx, &shop.team.owner, action).await.unwrap_err();
        assert!(refused(shop.rules(&redis)).await.public_message().contains("only"));
        assert_eq!(refused(shop.rules(&shop.app)).await.code(), "not_found");
        let real = shop.database("Shop db", "postgres", "long enough").await;
        let mut rules = shop.rules(&real);
        rules.data.as_mut().unwrap().keep = vec!["state".into()];
        assert_eq!(refused(rules).await.code(), "invalid");

        // Else it would run with whatever its env vars lead to.
        shop.act(shop.rules(&real)).await;
        shop.env(ScopeType::Service, &shop.app, "DATABASE_URL", "postgres://a:b@far.example/x")
            .await;
        shop.hear(&pull(ONE)).await;
        let copied = shop.copied().await;
        assert_eq!((copied.state, copied.database_id), (DataState::Failed, None));
        assert!(copied.reason.unwrap().contains("No env var"));
        let (row, ..) = shop.one().await;
        let vars =
            env_vars::Entity::find().filter(env_vars::Column::ScopeId.eq(&row.environment_id));
        assert!(vars.all(shop.cx.db.read()).await.unwrap().is_empty());
        assert!(shop.deploys().await.is_empty() && shop.waiting("git.push").await.is_empty());

        // Also if the database is gone.
        shop.env(ScopeType::Service, &shop.app, "PGHOST", "shop-db").await;
        shop.hear(&pull(TWO)).await;
        assert_eq!(shop.copied().await.state, DataState::Waiting);
    })
    .await;
}

#[tokio::test]
async fn whoever_shows_data_may_read_and_change_it() {
    both(|db| async move {
        let (shop, real) = Shop::with_data(db).await;
        let all = ["services.update", "databases.create", "backups.restore", "databases.update"];
        for missing in 0..all.len() {
            let mut some = all.to_vec();
            let right = some.remove(missing);
            let actor = shop.key(&some).await;
            for action in
                [shop.rules(&real), SetPreviewData { service_id: shop.app.clone(), data: None }]
            {
                let error = run(&shop.cx, &actor, action).await.unwrap_err();
                assert!(error.public_message().contains(right), "{right}: {error}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_password_that_is_also_a_word_is_replaced_only_where_it_is_one() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let real = shop.database("Shop db", "postgres", "postgres").await;
        let app = &shop.app;
        shop.env(ScopeType::Service, app, "URL", "postgres://postgres:postgres@shop-db/postgres")
            .await;
        shop.env(ScopeType::Service, app, "KIND", "postgres").await;
        shop.env(ScopeType::Service, app, "DB_PASSWORD", "postgres").await;
        shop.act(shop.rules(&real)).await;
        shop.hear(&pull(ONE)).await;
        data_done(&shop.cx, &shop.one().await.2.id, None).await.unwrap();
        let own = shop.service(shop.copied().await.database_id.as_ref().unwrap()).await.slug;
        let env = shop.env_of(&shop.deploys().await[0].id).await;
        let get = |name| &*env.iter().find(|(one, _)| one == name).unwrap().1;
        assert_eq!(get("KIND"), "postgres");
        let url = format!("postgres://postgres:{}@{own}/postgres", get("DB_PASSWORD"));
        assert_eq!((get("DB_PASSWORD").len(), get("URL")), (48, &*url));
    })
    .await;
}

#[tokio::test]
async fn the_database_of_a_preview_counts_for_the_limits() {
    both(|db| async move {
        let (shop, _) = Shop::with_data(db).await;
        for (most, previews) in [(3, 0), (4, 1)] {
            let tx = shop.cx.db.begin_write().await.unwrap();
            limits::Entity::delete_many().exec(&*tx).await.unwrap();
            let limit = limits::ActiveModel {
                id: Set("lim_1".into()),
                scope_type: Set(ScopeType::Team),
                scope_id: Set(shop.team.id.clone()),
                services_max: Set(Some(most)),
                ..Default::default()
            };
            limits::Entity::insert(limit).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(shop.hear(&pull(ONE)).await, previews, "{most}");
            let all = databases::Entity::find().all(shop.cx.db.read()).await.unwrap();
            assert_eq!(all.len(), 1 + previews, "{most}");
        }
    })
    .await;
}

/// Until `engine` has set the new one, both open the real database one after the other.
#[tokio::test]
async fn a_password_that_is_being_changed_does_not_leak() {
    both(|db| async move {
        let (shop, real) = Shop::with_data(db).await;
        let next = "the-next-pass%word/1";
        shop.act(SetPassword::new(&real, Some(next.into())).unwrap()).await;
        let url = "postgres://owner:the-next-pass%25word%2F1@shop-db:5432/app";
        shop.env(ScopeType::Service, &shop.app, "NEXT_URL", url).await;
        shop.env(ScopeType::Service, &shop.app, "NEXT", next).await;
        shop.hear(&pull(ONE)).await;
        data_done(&shop.cx, &shop.one().await.2.id, None).await.unwrap();
        let env = shop.env_of(&shop.deploys().await[0].id).await;
        let get = |name| &*env.iter().find(|(one, _)| one == name).unwrap().1;
        assert_eq!(get("NEXT"), get("PGPASSWORD"));
        assert_eq!(get("NEXT_URL"), get("DATABASE_URL"));
        assert!(env.iter().all(|(_, value)| !value.contains("next-pass") && value != PASSWORD));
    })
    .await;
}

#[tokio::test]
async fn it_names_the_databases_that_are_not_copied() {
    both(|db| async move {
        let (shop, real) = Shop::with_data(db).await;
        let warnings = async || {
            let plan = preview(&shop.cx, &shop.team.owner, shop.rules(&real)).await.unwrap();
            plan.warnings.join(" ")
        };
        assert!(!warnings().await.contains("Beside the app"));
        shop.database("Cache", "redis", "long enough").await;
        assert!(warnings().await.contains("there is also: Cache."));
    })
    .await;
}

/// Its value is read at the deploy, so it could be the login of the real database.
#[tokio::test]
async fn an_env_var_from_a_secret_store_stops_the_copy() {
    both(|db| async move {
        let (shop, _) = Shop::with_data(db).await;
        let settings = [("url", "https://vault.example.com"), ("token", "hunter2")];
        let settings = settings.map(|(name, value)| (name.to_owned(), Some(value.into())));
        let (team, kind) = (shop.team.id.clone(), ConnectionKind::Secrets);
        let vault =
            CreateConnection::new(team, kind, "vault".into(), "Safe".into(), settings.into());
        let store = FromStore { connection_id: shop.act(vault).await.id, path: "shop#URL".into() };
        let add = async |scope, id: &str| {
            shop.act(CreateEnvVar::from_store(scope, id, "STORED", store.clone())).await.id
        };
        let remove = async |id: String| shop.act(DeleteEnvVar { id }).await;
        let refused = async |copy: &str| {
            let deploy = CreateDeploy::new(copy, None);
            let error = run(&shop.cx, &shop.team.owner, deploy).await.unwrap_err();
            assert!(error.public_message().contains("STORED"), "{error}");
        };
        let failed = async || {
            let copied = shop.copied().await;
            assert_eq!((copied.state, copied.database_id), (DataState::Failed, None));
            assert!(copied.reason.unwrap().contains("STORED"));
        };

        // From the start, at the app itself.
        let var = add(ScopeType::Service, &shop.app).await;
        shop.hear(&pull(ONE)).await;
        failed().await;
        let (row, _, copy) = shop.one().await;
        assert!(shop.deploys().await.is_empty() && shop.waiting(DATA).await.is_empty());
        refused(&copy.id).await;
        remove(var).await;

        // While the data is being hidden.
        shop.act(RetryPreviewData { id: row.id.clone() }).await;
        let var = add(ScopeType::Team, &shop.team.id).await;
        data_done(&shop.cx, &copy.id, None).await.unwrap();
        failed().await;
        assert!(shop.deploys().await.is_empty());
        remove(var).await;
    })
    .await;
}

#[tokio::test]
async fn an_env_var_from_a_secret_store_that_comes_later_stops_the_next_deploy() {
    both(|db| async move {
        let (shop, _) = Shop::with_data(db).await;
        shop.hear(&pull(ONE)).await;
        let (_, details, copy) = shop.one().await;
        data_done(&shop.cx, &copy.id, None).await.unwrap();
        assert_eq!(shop.deploys().await.len(), 1);
        let settings = [("url", "https://vault.example.com"), ("token", "hunter2")];
        let settings = settings.map(|(name, value)| (name.to_owned(), Some(value.into())));
        let (team, kind) = (shop.team.id.clone(), ConnectionKind::Secrets);
        let vault =
            CreateConnection::new(team, kind, "vault".into(), "Safe".into(), settings.into());
        let store = FromStore { connection_id: shop.act(vault).await.id, path: "shop#URL".into() };
        for (scope, id) in [(ScopeType::Project, &shop.project), (ScopeType::Service, &shop.app)] {
            let var = CreateEnvVar::from_store(scope, id, "STORED", store.clone());
            let var = shop.act(var).await.id;
            let deploy = CreateDeploy::new(&copy.id, None);
            let error = run(&shop.cx, &shop.team.owner, deploy).await.unwrap_err();
            assert!(error.public_message().contains("STORED"), "{error}");

            // Nor does the copying of env vars take it along.
            let app = Found::find(shop.cx.db.read(), &shop.app).await.unwrap();
            let tx = shop.cx.db.begin_write().await.unwrap();
            super::super::actions::copy_vars(&shop.cx, &tx, &app, &details).await.unwrap();
            tx.commit().await.unwrap();
            let copied = env_vars::Entity::find()
                .filter(env_vars::Column::ScopeId.eq(&copy.environment_id))
                .all(shop.cx.db.read())
                .await
                .unwrap();
            assert!(!copied.is_empty() && copied.iter().all(|var| var.connection_id.is_none()));
            shop.act(DeleteEnvVar { id: var }).await;
        }
        let var = CreateEnvVar::from_store(ScopeType::Project, &shop.project, "STORED", store);
        shop.act(var).await;
        // The next push says why, and starts nothing.
        shop.hear(&pull(TWO)).await;
        assert_eq!(shop.copied().await.state, DataState::Failed);
        assert_eq!(shop.deploys().await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn an_env_var_that_comes_later_leads_a_deploy_by_hand_to_the_own_database() {
    both(|db| async move {
        let (shop, _) = Shop::with_data(db).await;
        shop.hear(&pull(ONE)).await;
        let (_, _, copy) = shop.one().await;
        data_done(&shop.cx, &copy.id, None).await.unwrap();
        let later = format!("host=shop-db password='{PASSWORD}'");
        shop.env(ScopeType::Project, &shop.project, "LATER_DSN", &later).await;
        shop.env(ScopeType::Team, &shop.team.id, "LATER_PASSWORD", PASSWORD).await;
        shop.env(ScopeType::Project, &shop.project, "PLAIN", "same").await;
        // What a person sets on the preview stays as it is.
        shop.env(ScopeType::Service, &copy.id, "MODE", "mine").await;
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let env: std::collections::BTreeMap<_, _> =
            shop.env_of(&deploy).await.into_iter().collect();
        assert!(!env["LATER_DSN"].contains("host=shop-db "), "{env:?}");
        assert!(env.values().all(|value| !value.contains(PASSWORD)), "{env:?}");
        assert_eq!(env["LATER_PASSWORD"], env["PGPASSWORD"]);
        assert_eq!((&*env["PLAIN"], &*env["MODE"]), ("same", "mine"));

        // The app itself keeps the real one.
        let deploy = shop.act(CreateDeploy::new(&shop.app, None)).await.id;
        let env = shop.env_of(&deploy).await;
        assert!(env.contains(&("LATER_DSN".into(), later)));
    })
    .await;
}

/// An env var can point to a database instead of holding its address.
#[tokio::test]
async fn an_app_that_is_connected_leads_its_previews_to_the_copy() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let real = shop.database("Shop db", "postgres", PASSWORD).await;
        let cache = shop.database("Cache", "redis", "long enough").await;
        let parts = [("DATABASE_URL", DatabasePart::Url), ("PGHOST", DatabasePart::Host)];
        shop.act(ConnectDatabase::new(&shop.app, &real, parts)).await;
        let redis = [("REDIS_URL", DatabasePart::Url)];
        shop.act(ConnectDatabase::new(&shop.app, &cache, redis)).await;
        shop.act(shop.rules(&real)).await;
        shop.hear(&pull(ONE)).await;
        // Such an env var is enough to know that the app uses the database.
        let copied = shop.copied().await;
        assert_eq!((copied.state, copied.reason), (DataState::Waiting, None));
        let own = copied.database_id.unwrap();
        let copy = shop.one().await.2;
        data_done(&shop.cx, &copy.id, None).await.unwrap();

        let of = async |deploy: &str| {
            let row = deploys::Entity::find_by_id(deploy).one(shop.cx.db.read()).await.unwrap();
            open_env(&shop.cx, &row.unwrap()).unwrap()
        };
        let env = of(&shop.deploys().await[0].id).await;
        let names = ["DATABASE_URL", "PGHOST", "PODNEST_PULL_REQUEST"];
        assert_eq!(env.keys().collect::<Vec<_>>(), names);
        let to = |id: &str, part| Some(FromDatabase { database_id: id.into(), part });
        assert_eq!(env["DATABASE_URL"].database, to(&own, DatabasePart::Url));
        assert_eq!(env["PGHOST"].database, to(&own, DatabasePart::Host));
        assert!(env["DATABASE_URL"].secret && env["DATABASE_URL"].value.expose().is_empty());
        // The deploy of the preview may read it, and gets the login of its own one.
        let slug = shop.service(&own).await.slug;
        for name in ["DATABASE_URL", "PGHOST"] {
            let from = env[name].database.as_ref().unwrap();
            let read = read_part(&shop.cx, &copy, from).await;
            let read = read.unwrap();
            assert!(read.expose().contains(&slug), "{}", read.expose());
            assert!(!read.expose().contains("p%2541"), "{}", read.expose());
        }

        // One of the project cannot point to a database today. If it ever does, it leads there too.
        let var = CreateEnvVar::new(ScopeType::Project, &shop.project, "LATER", "x".into());
        let var = shop.act(var).await.id;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let later = env_vars::ActiveModel {
            id: Set(var),
            database_id: Set(Some(real.clone())),
            database_part: Set(Some("url".into())),
            ..Default::default()
        };
        env_vars::Entity::update(later).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        assert_eq!(of(&deploy).await["LATER"].database, to(&own, DatabasePart::Url));

        // The app itself keeps the real one.
        let deploy = shop.act(CreateDeploy::new(&shop.app, None)).await.id;
        assert_eq!(of(&deploy).await["DATABASE_URL"].database, to(&real, DatabasePart::Url));
    })
    .await;
}
