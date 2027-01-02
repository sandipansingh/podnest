use podnest_core::{Error, Result, Secret};
use podnest_db::{
    Db,
    entities::*,
    kinds::{ScopeType, ServerKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};
use serde_json::{Value, json};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::{
        deploys::hidden_of_service,
        moves::MoveService,
        projects::CreateProject,
        servers::ONLINE,
        teams::limits::{Amounts, CreateLimit},
    },
    preview, run,
    testing::Team,
    undo,
};

/// A team with a project, and a database in it.
struct Shop {
    cx: Cx,
    team: Team,
    project: String,
    environment: String,
    id: String,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let tx = cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_1".into()),
            name: Set("This server".into()),
            kind: Set(ServerKind::Local),
            roles: Set(podnest_db::values::Json(json!(["run", "build"]))),
            builds_at_once: Set(1),
            status: Set("ok".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let project = CreateProject::new(&team.id, "Shop");
        let project = done(run(&cx, &team.owner, project).await).0.id;
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap().id;
        let mut shop = Self { cx, team, project, environment, id: String::new() };
        shop.id = done(run(&shop.cx, &shop.team.admin, shop.create("Shop DB")).await).0.id;
        shop
    }

    fn create(&self, name: &str) -> CreateDatabase {
        CreateDatabase::new(NewDatabase {
            environment_id: self.environment.clone(),
            server_id: "srv_1".into(),
            name: name.into(),
            engine: "postgres".into(),
            ..Default::default()
        })
        .unwrap()
    }

    async fn run<A: Action>(&self, action: A) -> (A::Output, String) {
        done(run(&self.cx, &self.team.admin, action).await)
    }

    async fn undo(&self, event: &str) -> Result<Outcome<Value>> {
        undo(&self.cx, &self.team.admin, event).await
    }

    async fn rows(&self) -> (services::Model, databases::Model, volumes::Model) {
        let db = self.cx.db.read();
        let service = services::Entity::find_by_id(&self.id).one(db).await.unwrap().unwrap();
        let mut found = databases::Entity::find().all(db).await.unwrap();
        found.retain(|row| row.service_id == self.id);
        let mut volumes = volumes::Entity::find().all(db).await.unwrap();
        volumes.retain(|row| row.service_id == self.id);
        assert_eq!((found.len(), volumes.len()), (1, 1));
        (service, found.remove(0), volumes.remove(0))
    }

    /// How many jobs wait for this database.
    async fn jobs(&self) -> usize {
        let jobs = jobs::Entity::find().all(self.cx.db.read()).await.unwrap();
        for job in &jobs {
            assert_eq!(job.payload.0["handler"], APPLY);
            assert_eq!(job.server_id, "srv_1");
            assert_eq!(job.group_key.as_deref(), job.payload.0["service_id"].as_str());
        }
        jobs.iter().filter(|job| job.group_key.as_deref() == Some(&self.id)).count()
    }

    fn password(&self, database: &databases::Model) -> String {
        let sealed = database.next_password_sealed.as_ref().or(database.password_sealed.as_ref());
        let place = password_place(&database.id);
        String::from_utf8(self.cx.secrets.open(sealed.unwrap().as_str(), &place).unwrap()).unwrap()
    }
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn field<T>(result: Result<T>) -> String {
    match result.err().expect("an error") {
        Error::Invalid { field, .. } => field,
        error => panic!("{error}"),
    }
}

#[tokio::test]
async fn a_database_is_created_with_everything_it_needs() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (service, database, volume) = shop.rows().await;
        assert_eq!((service.name.as_str(), service.slug.as_str()), ("Shop DB", "shop-db"));
        assert_eq!(service.server_id, "srv_1");
        assert_eq!((database.engine.as_str(), database.version.as_str()), ("postgres", "18"));
        assert_eq!(database.username.as_deref(), Some("app"));
        assert_eq!(database.database_name.as_deref(), Some("app"));
        assert_eq!(volume.marker_id, None);
        assert_eq!(shop.password(&database).len(), 48);
        assert_eq!(shop.jobs().await, 1);

        // Two databases never share an address or a password.
        let second = shop.run(shop.create("Shop DB")).await.0.id;
        let second = services::Entity::find_by_id(second).one(shop.cx.db.read()).await.unwrap();
        assert_eq!(second.unwrap().slug, "shop-db-2");
        let all = databases::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert_ne!(shop.password(&all[0]), shop.password(&all[1]));
    })
    .await;
}

#[tokio::test]
async fn a_database_never_takes_the_name_of_a_part_of_podnest() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for name in ["Podnest", "podnest", "podnest web", "Podnest!"] {
            let id = shop.run(shop.create(name)).await.0.id;
            let row = services::Entity::find_by_id(id).one(shop.cx.db.read()).await.unwrap();
            let slug = row.unwrap().slug;
            assert!(!slug.starts_with("podnest-"), "{slug}");
        }
    })
    .await;
}

#[tokio::test]
async fn wrong_input_is_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let refused = async |change: fn(&mut CreateDatabase)| {
            let mut action = shop.create("Other");
            change(&mut action);
            field(run(&shop.cx, &shop.team.admin, action).await)
        };
        assert_eq!(refused(|new| new.name = " ".into()).await, "name");
        assert_eq!(refused(|new| new.engine = "oracle".into()).await, "engine");
        assert_eq!(refused(|new| new.version = Some("18 --privileged".into())).await, "version");
        assert_eq!(refused(|new| new.username = Some("a\"b".into())).await, "username");
        assert_eq!(refused(|new| new.username = Some("root".into())).await, "username");
        assert_eq!(refused(|new| new.database_name = Some("".into())).await, "database_name");
        assert_eq!(refused(|new| new.password = Secret::from("short")).await, "password");
        assert_eq!(refused(|new| new.password = Secret::from("long enough\n")).await, "password");
        assert_eq!(refused(|new| new.limits.memory_mb = 10).await, "memory_mb");
        assert_eq!(refused(|new| new.limits.cpu_milli = Some(0)).await, "cpu_milli");
        assert_eq!(refused(|new| new.limits.image = Some("a b".into())).await, "image");
        assert_eq!(refused(|new| new.server_id = "srv_2".into()).await, "server_id");
        assert_eq!(databases::Entity::find().all(shop.cx.db.read()).await.unwrap().len(), 1);
    })
    .await;
}

/// PostgreSQL keeps its data in another folder since version 18, so the wrong version loses it.
#[tokio::test]
async fn an_image_for_another_version_is_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let admin = &shop.team.admin;
        let create = |name: &str, version: Option<&str>, image: &str| CreateDatabase {
            version: version.map(Into::into),
            limits: Limits { image: Some(image.into()), ..Default::default() },
            ..shop.create(name)
        };
        for (version, image) in [("18", "postgis/postgis:17-3.5"), ("17", "pgvector/pgvector:pg18")]
        {
            let new = create("Films", Some(version), image);
            assert_eq!(field(run(&shop.cx, admin, new).await), "version", "{image}");
        }
        // Without a version, the image tells it.
        let new = create("Maps", None, "pgvector/pgvector:pg17");
        let id = shop.run(new).await.0.id;
        let all = databases::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert_eq!(all.iter().find(|row| row.service_id == id).unwrap().version, "17");

        // The one that is there has version 18.
        let change = |image: &str| ChangeDatabase {
            id: shop.id.clone(),
            name: "Shop DB".into(),
            limits: Limits { image: Some(image.into()), ..Default::default() },
        };
        let wrong = run(&shop.cx, admin, change("pgvector/pgvector:pg17")).await;
        assert_eq!(field(wrong), "version");
        shop.run(change("pgvector/pgvector:pg18")).await;
    })
    .await;
}

#[tokio::test]
async fn a_password_change_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (_, before, _) = shop.rows().await;
        let old = shop.password(&before);
        let action = SetPassword::new(&shop.id, Some(Secret::from("correct horse"))).unwrap();
        let event = shop.run(action).await.1;
        let (_, changed, _) = shop.rows().await;
        // The database still has the old one, so both are kept until engine has changed it.
        assert_eq!(changed.password_sealed, before.password_sealed);
        assert_eq!(shop.password(&changed), "correct horse");
        assert_eq!(shop.jobs().await, 2);

        // This is what engine saves afterwards.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let next = changed.next_password_sealed.clone();
        let mut row = changed.into_active_model();
        row.password_sealed = Set(next);
        row.next_password_sealed = Set(None);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        done(shop.undo(&event).await);
        let (_, undone, _) = shop.rows().await;
        assert_eq!(shop.password(&undone), old);

        // A random one if none is given.
        shop.run(SetPassword::new(&shop.id, None).unwrap()).await;
        let (_, random, _) = shop.rows().await;
        assert_eq!(shop.password(&random).len(), 48);
        // Now a newer one is in the way.
        assert_eq!(shop.undo(&event).await.unwrap_err().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn limits_change_and_other_settings_stay() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.run(StopDatabase { id: shop.id.clone() }).await;
        let limits = Limits { memory_mb: 2048, cpu_milli: Some(500), ..Default::default() };
        let change = ChangeDatabase { id: shop.id.clone(), name: "Orders".into(), limits };
        let event = shop.run(change).await.1;
        let (service, ..) = shop.rows().await;
        assert_eq!((service.name.as_str(), service.slug.as_str()), ("Orders", "shop-db"));
        let settings = Settings::read(&service).unwrap();
        assert_eq!((settings.limits.memory_mb, settings.limits.cpu_milli), (2048, Some(500)));
        assert!(settings.stopped);

        done(shop.undo(&event).await);
        let (service, ..) = shop.rows().await;
        assert_eq!(service.name, "Shop DB");
        assert_eq!(Settings::read(&service).unwrap().limits, Limits::default());
    })
    .await;
}

#[tokio::test]
async fn the_program_gets_settings_of_its_own() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let limits = async || Settings::read(&shop.rows().await.0).unwrap().limits;
        let change = |options: Value| {
            let limits = Limits::default().with(&[("options".to_owned(), options)].into()).unwrap();
            ChangeDatabase { id: shop.id.clone(), name: "Shop DB".into(), limits }
        };
        let event = shop.run(change(json!({ "max_connections": "300" }))).await.1;
        assert_eq!(limits().await.options["max_connections"], "300");
        let (service, database, _) = shop.rows().await;
        let spec = spec(&service, &database, "vol", Secret::default(), None).unwrap();
        assert_eq!(spec.options["max_connections"], "300");
        assert_eq!(
            limits().await.with(&[("options".to_owned(), Value::Null)].into()).unwrap(),
            Limits::default()
        );

        let tx = shop.cx.db.begin_write().await.unwrap();
        let shown = change(json!({ "work_mem": "8MB" })).preview(&tx).await.unwrap();
        drop(tx);
        assert_eq!(shown.warnings.len(), 2, "{:?}", shown.warnings);
        assert!(shown.warnings[1].contains("does not start"));

        for options in [json!({ "port": "1" }), json!({ "primary_conninfo": "x" })] {
            assert_eq!(field(run(&shop.cx, &shop.team.admin, change(options)).await), "options");
        }
        // Such as one that keeps the database from starting.
        done(shop.undo(&event).await);
        assert_eq!(limits().await, Limits::default());

        let mut wrong = shop.create("Second");
        wrong.limits.options = [("hba_file".to_owned(), "/x".to_owned())].into();
        assert_eq!(field(run(&shop.cx, &shop.team.admin, wrong).await), "options");
        let mut file = shop.create("File");
        file.engine = "sqlite".into();
        file.limits.options = [("cache_size".to_owned(), "1".to_owned())].into();
        assert_eq!(field(run(&shop.cx, &shop.team.admin, file).await), "options");
    })
    .await;
}

#[tokio::test]
async fn a_database_stops_starts_and_restarts() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.id.clone();
        let settings = async || Settings::read(&shop.rows().await.0).unwrap();
        let event = shop.run(StopDatabase { id: id.clone() }).await.1;
        assert!(settings().await.stopped);
        let again = run(&shop.cx, &shop.team.admin, StopDatabase { id: id.clone() }).await;
        assert_eq!(again.unwrap_err().code(), "conflict");
        done(shop.undo(&event).await);
        assert!(!settings().await.stopped);

        shop.run(StopDatabase { id: id.clone() }).await;
        let restart = run(&shop.cx, &shop.team.admin, RestartDatabase { id: id.clone() }).await;
        assert_eq!(restart.unwrap_err().code(), "conflict");
        shop.run(StartDatabase { id: id.clone() }).await;

        // Members may restart, but not stop.
        let before = settings().await.restarted_at;
        done(run(&shop.cx, &shop.team.member, RestartDatabase { id: id.clone() }).await);
        assert_ne!(settings().await.restarted_at, before);
        let stop = run(&shop.cx, &shop.team.member, StopDatabase { id }).await;
        assert_eq!(stop.unwrap_err().code(), "forbidden");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_database_comes_back_with_its_volume() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.id.clone();
        let event = shop.run(DeleteDatabase { id: id.clone() }).await.1;
        let (service, _, volume) = shop.rows().await;
        assert!(service.deleted_at.is_some());
        assert_eq!(volume.deleted_at, service.deleted_at);
        assert_eq!(shop.jobs().await, 2);
        for error in [
            run(&shop.cx, &shop.team.admin, DeleteDatabase { id: id.clone() }).await.unwrap_err(),
            run(&shop.cx, &shop.team.admin, StopDatabase { id: id.clone() }).await.unwrap_err(),
        ] {
            assert_eq!(error.code(), "not_found");
        }

        done(shop.undo(&event).await);
        let (service, _, volume) = shop.rows().await;
        assert_eq!((service.deleted_at, volume.deleted_at), (None, None));
        assert_eq!(shop.jobs().await, 3);

        // It cannot come back into a project that is gone.
        shop.run(DeleteDatabase { id: id.clone() }).await;
        let project = crate::areas::projects::DeleteProject { id: shop.project.clone() };
        shop.run(project).await;
        let restore = run(&shop.cx, &shop.team.admin, RestoreDatabase { id }).await;
        assert_eq!(restore.unwrap_err().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_approval_and_strangers_see_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let password = || SetPassword::new(&shop.id, None).unwrap();
        let outcome = run(&shop.cx, &ai, password()).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }));
        // What a person threw away stays away until a person wants it back.
        let id = shop.id.clone();
        let event = shop.run(DeleteDatabase { id: id.clone() }).await.1;
        let outcome = run(&shop.cx, &ai, RestoreDatabase { id }).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }));
        done(shop.undo(&event).await);
        assert_eq!(shop.rows().await.1.next_password_sealed, None);
        // The image decides what code runs, also when a database comes back out of the bin.
        let outcome = run(&shop.cx, &ai, shop.create("Second")).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }));
        shop.run(DeleteDatabase { id: shop.id.clone() }).await;
        let restore = || RestoreDatabase { id: shop.id.clone() };
        let outcome = run(&shop.cx, &ai, restore()).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }));
        shop.run(restore()).await;

        let other = Team::add(&shop.cx, "other").await;
        let error = run(&shop.cx, &other.owner, password()).await.unwrap_err();
        assert_eq!(error.code(), "not_found");
        let member = run(&shop.cx, &shop.team.member, password()).await.unwrap_err();
        assert_eq!(member.code(), "forbidden");
    })
    .await;
}

#[tokio::test]
async fn no_password_is_in_a_record() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let first = shop.password(&shop.rows().await.1);
        shop.run(SetPassword::new(&shop.id, Some(Secret::from("hunter2hunter2"))).unwrap()).await;
        let records = audit_events::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let jobs = jobs::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let text = format!("{records:?}{jobs:?}");
        assert!(text.contains("databases.set_password"));
        assert!(!text.contains("hunter2") && !text.contains(&first));
    })
    .await;
}

#[tokio::test]
async fn a_password_is_hidden_in_a_log_however_the_database_writes_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let first = shop.password(&shop.rows().await.1);
        let next = r"it's a\pass";
        shop.run(SetPassword::new(&shop.id, Some(Secret::from(next))).unwrap()).await;
        let hidden = hidden_of_service(&shop.cx, &shop.id).await.unwrap();
        // The last one is the SHA-256 of the password.
        for form in [
            &*first,
            next,
            r"it''s a\pass",
            r"it\'s a\\pass",
            "postgres://app:it%27s%20a%5Cpass@db/app",
            "9363299920f9fc9de4550cfb9178eed8283242739f799b2926266705f750640b",
        ] {
            let shown = hidden.hide(&format!("STATEMENT:  ALTER ROLE app PASSWORD '{form}'"));
            assert!(!shown.contains("pass@") && !shown.contains(form), "{shown}");
            assert!(shown.starts_with("STATEMENT:  ALTER ROLE app PASSWORD '"), "{shown}");
        }

        // This kind has a token in place of the password.
        let new = NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: "srv_1".into(),
            name: "Edge".into(),
            engine: "libsql".into(),
            ..Default::default()
        };
        let (made, _) = shop.run(CreateDatabase::new(new).unwrap()).await;
        let row = databases::Entity::find().filter(databases::Column::ServiceId.eq(&made.id));
        let row = row.one(shop.cx.db.read()).await.unwrap().unwrap();
        let password = Secret::from(shop.password(&row));
        let url = url_to_show(shop.cx.db.read(), &made.id, &password, true).await.unwrap();
        let url = url.unwrap();
        let token = url.expose().split_once("authToken=").unwrap().1;
        assert!(token.len() > 20);
        let hidden = hidden_of_service(&shop.cx, &made.id).await.unwrap();
        assert_eq!(hidden.hide(&format!("Bearer {token}")), "Bearer ***");
    })
    .await;
}

#[tokio::test]
async fn too_little_memory_for_this_kind_is_refused_at_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = |memory_mb| {
            CreateDatabase::new(NewDatabase {
                environment_id: shop.environment.clone(),
                server_id: "srv_1".into(),
                name: "Cache".into(),
                engine: "dragonfly".into(),
                limits: Limits { memory_mb, ..Default::default() },
                ..Default::default()
            })
            .unwrap()
        };
        let plan = crate::preview(&shop.cx, &shop.team.admin, new(300)).await;
        assert_eq!(field(plan), "memory_mb");
        let id = shop.run(new(320)).await.0.id;
        let limits = Limits { memory_mb: 300, ..Default::default() };
        let change = ChangeDatabase { id, name: "Cache".into(), limits };
        let plan = crate::preview(&shop.cx, &shop.team.admin, change).await;
        assert_eq!(field(plan), "memory_mb");
    })
    .await;
}

#[tokio::test]
async fn a_database_is_opened_to_the_internet_and_closed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let open = |port| SetPublicAccess {
            id: shop.id.clone(),
            port,
            enabled: true,
            tls: None,
            dashboard: None,
            allowed: None,
        };
        assert!(SetPublicAccess::RISK == Risk::Risky);
        let (_, event) = shop.run(open(None)).await;
        let (_, database, _) = shop.rows().await;
        assert_eq!((database.public_port, database.tls), (Some(20_000), true));
        assert_eq!(shop.jobs().await, 2);

        // The key is sealed, and an app can check who it talks to with the certificate.
        let rows = certificates::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].chain.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(!rows[0].key_sealed.as_str().contains("PRIVATE KEY"));
        let tls = open_certificate(&shop.cx.secrets, &rows[0]).unwrap();
        assert!(tls.key.expose().contains("PRIVATE KEY"));
        let records = audit_events::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert!(!format!("{records:?}").contains("PRIVATE KEY"));

        // The next one gets the next port, and cannot take this one.
        let second = shop.run(shop.create("Second")).await.0.id;
        let other = |port| SetPublicAccess {
            id: second.clone(),
            port,
            enabled: true,
            tls: None,
            dashboard: None,
            allowed: None,
        };
        let taken = run(&shop.cx, &shop.team.admin, other(Some(20_000))).await;
        assert_eq!(field(taken), "port");
        shop.run(other(None)).await;
        let all = databases::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert!(all.iter().any(|row| row.public_port == Some(20_001)));

        shop.undo(&event).await.unwrap();
        let (_, database, _) = shop.rows().await;
        assert_eq!((database.public_port, database.tls), (None, false));
        // Opened again, it shows the same certificate, so programs still trust it.
        shop.run(open(Some(15_432))).await;
        assert_eq!(shop.rows().await.1.public_port, Some(15_432));
        let again = certificates::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert!(again.contains(&rows[0]) && again.len() == 2);

        for port in [0, 22, 80, 443, 1023, 65_536, -1] {
            assert_eq!(field(run(&shop.cx, &shop.team.admin, open(Some(port))).await), "port");
        }
        let member = run(&shop.cx, &shop.team.member, open(None)).await;
        assert_eq!(member.unwrap_err().code(), "forbidden");
    })
    .await;
}

#[tokio::test]
async fn a_certificate_of_somebody_else_is_never_used() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        certificates::Entity::insert(certificates::ActiveModel {
            id: Set(new_id("crt")),
            team_id: Set(shop.team.id.clone()),
            name: Set(format!("database:{}", shop.id)),
            chain: Set("somebody else's".into()),
            key_sealed: Set(shop.cx.secrets.seal(b"key", "x").unwrap().into()),
            expires_at: Set(0),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(certificate(shop.cx.db.read(), &shop.id).await.unwrap().is_none());
        let id = shop.id.clone();
        shop.run(SetPublicAccess {
            id,
            port: None,
            enabled: true,
            tls: None,
            dashboard: None,
            allowed: None,
        })
        .await;
        let own = certificate(shop.cx.db.read(), &shop.id).await.unwrap().unwrap();
        assert!(own.chain.starts_with("-----BEGIN CERTIFICATE-----"));
    })
    .await;
}

#[tokio::test]
async fn a_person_is_told_what_opening_and_restoring_mean() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let open = |id: &str| SetPublicAccess {
            id: id.into(),
            port: Some(15_432),
            enabled: true,
            tls: None,
            dashboard: None,
            allowed: None,
        };
        // MySQL lets programs in without TLS, and Redis does not.
        let new = CreateDatabase::new(NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: "srv_1".into(),
            name: "Cache".into(),
            engine: "redis".into(),
            ..Default::default()
        });
        let redis = shop.run(new.unwrap()).await.0.id;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: "srv_1".into(),
            name: "Orders".into(),
            engine: "mysql".into(),
            ..Default::default()
        });
        let mysql = shop.run(new.unwrap()).await.0.id;
        for (id, plain) in [(&shop.id, false), (&redis, false), (&mysql, true)] {
            let plan = crate::preview(&shop.cx, &shop.team.admin, open(id)).await.unwrap();
            let warned =
                plan.warnings.iter().any(|text| text.contains("do not ask for encryption"));
            assert_eq!(warned, plain, "{plan:?}");
        }

        shop.run(open(&shop.id)).await;
        let found = connection(shop.cx.db.read(), &shop.id).await.unwrap().1;
        assert_eq!((found.tls, found.tls_only), (true, true));
        shop.run(DeleteDatabase { id: shop.id.clone() }).await;
        let restore = RestoreDatabase { id: shop.id.clone() };
        let plan = crate::preview(&shop.cx, &shop.team.admin, restore).await.unwrap();
        assert!(plan.warnings.iter().any(|text| text.contains("port 15432")), "{plan:?}");
        shop.run(DeleteDatabase { id: redis.clone() }).await;
        let restore = RestoreDatabase { id: redis };
        let plan = crate::preview(&shop.cx, &shop.team.admin, restore).await.unwrap();
        assert!(plan.warnings.is_empty(), "{plan:?}");
    })
    .await;
}

#[tokio::test]
async fn the_limits_of_a_team_hold() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let size = |memory_mb, cpu_milli| Limits { memory_mb, cpu_milli, ..Default::default() };
        let change =
            |id: &str, limits| ChangeDatabase { id: id.into(), name: "Shop DB".into(), limits };
        shop.run(change(&shop.id, size(600, None))).await;
        let limit = CreateLimit::new(ScopeType::Team, &shop.team.id, Amounts::memory(1000));
        done(run(&shop.cx, &shop.team.owner, limit).await);

        let refused = |result: Result<Outcome<Ref>>| {
            let error = result.unwrap_err();
            assert_eq!(error.code(), "conflict", "{error}");
        };
        let mut second = shop.create("Second");
        second.limits = size(500, None);
        refused(run(&shop.cx, &shop.team.admin, second).await);
        let mut second = shop.create("Second");
        second.limits = size(400, None);
        let second = shop.run(second).await.0.id;

        refused(run(&shop.cx, &shop.team.admin, change(&second, size(401, None))).await);
        refused(run(&shop.cx, &shop.team.admin, change(&shop.id, size(601, None))).await);
        assert_eq!(shop.jobs().await, 2, "a refused change must not reach engine");
        // Smaller is always fine, and so is what does not grow.
        shop.run(change(&second, size(300, None))).await;

        shop.run(DeleteDatabase { id: second.clone() }).await;
        shop.run(change(&shop.id, size(800, None))).await;
        let restore = RestoreDatabase { id: second };
        refused(run(&shop.cx, &shop.team.admin, restore).await);
    })
    .await;
}

#[tokio::test]
async fn a_database_without_tls_warns_before_it_is_opened() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: "srv_1".into(),
            name: "Cache".into(),
            engine: "dragonfly".into(),
            ..Default::default()
        });
        let id = shop.run(new.unwrap()).await.0.id;
        let open = |tls| SetPublicAccess {
            id: id.clone(),
            port: None,
            enabled: true,
            tls,
            dashboard: None,
            allowed: None,
        };
        let plan = crate::preview(&shop.cx, &shop.team.admin, open(None)).await.unwrap();
        assert!(plan.warnings.iter().any(|text| text.contains("not encrypted")), "{plan:?}");
        let wrong = crate::preview(&shop.cx, &shop.team.admin, open(Some(true))).await;
        assert_eq!(field(wrong), "tls");
        shop.run(open(None)).await;
        assert!(certificates::Entity::find().one(shop.cx.db.read()).await.unwrap().is_none());
    })
    .await;
}

/// A SQLite database and an app next to it.
async fn with_file(db: Db) -> (Shop, String) {
    let mut shop = Shop::new(db).await;
    let new = NewDatabase {
        environment_id: shop.environment.clone(),
        server_id: "srv_1".into(),
        name: "Orders".into(),
        engine: "sqlite".into(),
        ..Default::default()
    };
    shop.id = shop.run(CreateDatabase::new(new).unwrap()).await.0.id;
    let app = shop.app("Web", &shop.environment, "srv_1").await;
    (shop, app)
}

impl Shop {
    async fn app(&self, name: &str, environment: &str, server: &str) -> String {
        let id = new_id("svc");
        let tx = self.cx.db.begin_write().await.unwrap();
        services::Entity::insert(services::ActiveModel {
            id: Set(id.clone()),
            environment_id: Set(environment.into()),
            server_id: Set(server.into()),
            kind: Set(ServiceKind::App),
            name: Set(name.into()),
            slug: Set(id.to_lowercase().replace('_', "-")),
            settings: Set(podnest_db::values::Json(json!({}))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn refused<A: Action>(&self, action: A) -> String {
        let error = run(&self.cx, &self.team.owner, action).await.err().expect("an error");
        assert_eq!(error.code(), "conflict", "{error}");
        error.public_message()
    }
}

#[tokio::test]
async fn an_app_gets_the_folder_of_a_file_and_the_database_stays_while_it_has_it() {
    both(|db| async move {
        let (shop, app) = with_file(db).await;
        let db = shop.cx.db.read();
        let (_, before) = connection(db, &shop.id).await.unwrap();
        assert!(before.is_file && before.folders.is_empty() && before.username.is_none());
        assert_eq!(before.url_without_password, "file:/data/app.db");

        let (row, event) =
            shop.run(ConnectApp::new(&shop.id, &app, Some("/srv//db/".into()))).await;
        let (_, now) = connection(db, &shop.id).await.unwrap();
        assert_eq!(now.folders.len(), 1);
        assert_eq!(now.folders[0].file, "/srv/db/app.db");
        assert_eq!((&now.folders[0].id, &*now.folders[0].app), (&row.id, "Web"));
        assert!(shop.refused(ConnectApp::new(&shop.id, &app, None)).await.contains("already"));

        // The app's row leads to the database's own volume.
        let service = services::Entity::find_by_id(&app).one(db).await.unwrap().unwrap();
        let of_app = crate::areas::volumes::of(db, &app).await.unwrap().remove(0);
        assert_eq!(volume_of(db, &service, &of_app).await.unwrap(), shop.rows().await.2.id);

        let delete = || DeleteDatabase { id: shop.id.clone() };
        assert!(shop.refused(delete()).await.contains("Web"));
        // Undoing it takes the folder away again, and leaves the data.
        shop.undo(&event).await.unwrap();
        assert!(connection(db, &shop.id).await.unwrap().1.folders.is_empty());
        let change = crate::preview(&shop.cx, &shop.team.owner, delete()).await.unwrap();
        assert!(change.warnings[0].contains("restart it first"), "{:?}", change.warnings);
        shop.run(delete()).await;
        let back = crate::areas::volumes::RestoreVolume { id: row.id.clone() };
        assert!(shop.refused(back).await.contains("not there any more"));
    })
    .await;
}

#[tokio::test]
async fn only_someone_with_a_right_to_the_database_brings_a_folder_back() {
    use crate::areas::volumes::{DeleteVolume, RestoreVolume};
    both(|db| async move {
        let (shop, app) = with_file(db).await;
        let id = shop.run(ConnectApp::new(&shop.id, &app, None)).await.0.id;
        let admin = &shop.team.admin;
        let may = async |permissions: &[&str]| {
            let role = new_id("role");
            let tx = shop.cx.db.begin_write().await.unwrap();
            let row = roles::ActiveModel {
                id: Set(role.clone()),
                team_id: Set(Some(shop.team.id.clone())),
                name: Set(role.clone()),
                permissions: Set(podnest_db::values::Json(json!(permissions))),
                built_in: Set(false),
            };
            roles::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            members::Entity::update_many()
                .set(members::ActiveModel { role_id: Set(role), ..Default::default() })
                .filter(members::Column::UserId.eq(&admin.id))
                .exec(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        may(&["*.read", "volumes.*"]).await;
        // Taking it away is safe, so the rights to the app are enough.
        let delete = DeleteVolume { service_id: app.clone(), id: id.clone() };
        done(run(&shop.cx, admin, delete).await);
        let restore = || RestoreVolume { id: id.clone() };
        let error = run(&shop.cx, admin, restore()).await.expect_err("an error");
        assert_eq!(error.code(), "forbidden");
        may(&["*.read", "volumes.*", "databases.update"]).await;
        done(run(&shop.cx, admin, restore()).await);
        assert_eq!(connection(shop.cx.db.read(), &shop.id).await.unwrap().1.folders.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_file_is_only_for_apps_next_to_it() {
    both(|db| async move {
        let (shop, _) = with_file(db).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_2".into()),
            name: Set("Second".into()),
            kind: Set(ServerKind::Ssh),
            roles: Set(podnest_db::values::Json(json!(["run", "build"]))),
            builds_at_once: Set(1),
            status: Set("ok".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let far = shop.app("Far", &shop.environment, "srv_2").await;
        let said = shop.refused(ConnectApp::new(&shop.id, &far, None)).await;
        assert!(said.contains("same server"), "{said}");

        let project = shop.run(CreateProject::new(&shop.team.id, "Other")).await.0.id;
        let all = environments::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let other = all.into_iter().find(|one| one.project_id == project).unwrap().id;
        let elsewhere = shop.app("Elsewhere", &other, "srv_1").await;
        let said = shop.refused(ConnectApp::new(&shop.id, &elsewhere, None)).await;
        assert!(said.contains("same environment"), "{said}");

        // PostgreSQL needs no folder.
        let postgres = shop.run(shop.create("Shop DB")).await.0.id;
        let near = shop.app("Near", &shop.environment, "srv_1").await;
        let said = shop.refused(ConnectApp::new(&postgres, &near, None)).await;
        assert!(said.contains("address"), "{said}");
    })
    .await;
}

#[tokio::test]
async fn an_app_with_the_file_cannot_leave_and_a_copy_gets_its_own() {
    use crate::areas::copies::{ChangeEnvironment, DuplicateEnvironment, DuplicateService};
    both(|db| async move {
        let (shop, app) = with_file(db).await;
        shop.run(ConnectApp::new(&shop.id, &app, None)).await;
        let owner = &shop.team.owner;
        let copy = DuplicateEnvironment::new(&shop.environment, "staging");
        let copy = done(run(&shop.cx, owner, copy).await).0.id;
        let db = shop.cx.db.read();
        let mut copied = services::Entity::find().all(db).await.unwrap();
        copied.retain(|service| service.environment_id == copy);
        let file = copied.iter().find(|service| service.name == "Orders").unwrap();
        let web = copied.iter().find(|service| service.name == "Web").unwrap();
        let folders = connection(db, &file.id).await.unwrap().1.folders;
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].service_id, web.id);
        assert_eq!(connection(db, &shop.id).await.unwrap().1.folders.len(), 1);

        let to = copy;
        let leave = ChangeEnvironment { service_id: app.clone(), environment_id: to };
        assert!(shop.refused(leave).await.contains("storage"));

        let alone = DuplicateService::new(&app, "Web 2");
        let said = crate::preview(&shop.cx, owner, alone).await.unwrap().warnings.join(" ");
        assert!(said.contains("\"Orders\" at /data"), "{said}");
    })
    .await;
}

#[tokio::test]
async fn a_file_has_no_password_no_internet_and_no_stop() {
    both(|db| async move {
        let (shop, _) = with_file(db).await;
        let id = || shop.id.clone();
        let open = SetPublicAccess {
            id: id(),
            enabled: true,
            port: None,
            tls: None,
            dashboard: None,
            allowed: None,
        };
        for said in [
            shop.refused(StopDatabase { id: id() }).await,
            shop.refused(SetPassword::new(id(), None).unwrap()).await,
            shop.refused(open).await,
        ] {
            assert!(said.contains("a file"), "{said}");
        }
        shop.run(RestartDatabase { id: id() }).await;
        let kinds = kinds().unwrap();
        let files: Vec<_> = kinds.iter().filter(|kind| kind.is_file).map(|kind| kind.id).collect();
        assert_eq!(files, ["sqlite"]);
        let kind = kinds.iter().find(|kind| kind.is_file).unwrap();
        assert!(kind.has_database_name && !kind.has_username && !kind.tls);
    })
    .await;
}

/// Its data would stay behind on the old server, or be copied while the app writes.
#[tokio::test]
async fn no_app_gets_the_folder_while_one_of_them_moves() {
    use crate::areas::{
        deploys::switch_group,
        moves,
        volumes::{DeleteVolume, RestoreVolume},
    };
    both(|db| async move {
        let (shop, app) = with_file(db).await;
        let connect = || ConnectApp::new(&shop.id, &app, None);
        let id = shop.run(connect()).await.0.id;
        shop.run(DeleteVolume { service_id: app.clone(), id: id.clone() }).await;
        for moving in [&app, &shop.id] {
            let job = NewJob {
                kind: JobKind::Update,
                payload: json!({ "handler": moves::HANDLER }),
                server_id: "srv_1".to_owned(),
                group_key: Some(switch_group(moving)),
                run_at_ms: 0,
            };
            let tx = shop.cx.db.begin_write().await.unwrap();
            queue::enqueue(&tx, job).await.unwrap();
            tx.commit().await.unwrap();
            assert!(shop.refused(connect()).await.contains("moving"));
            assert!(shop.refused(RestoreVolume { id: id.clone() }).await.contains("moving"));
            let tx = shop.cx.db.begin_write().await.unwrap();
            queue::cancel_waiting(&tx, &switch_group(moving)).await.unwrap();
            tx.commit().await.unwrap();
        }
        shop.run(connect()).await;
    })
    .await;
}

impl Shop {
    /// A place for backups.
    async fn store(&self) -> String {
        let tx = self.cx.db.begin_write().await.unwrap();
        backup_stores::Entity::insert(backup_stores::ActiveModel {
            id: Set("sto_1".into()),
            team_id: Set(self.team.id.clone()),
            name: Set("This server".into()),
            kind: Set(podnest_db::kinds::StoreKind::Local),
            settings_sealed: Set("sealed".to_owned().into()),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        "sto_1".into()
    }

    async fn volumes(&self) -> Vec<volumes::Model> {
        volumes::Entity::find().all(self.cx.db.read()).await.unwrap()
    }

    async fn fail(&self, why: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let jobs = jobs::Entity::find().all(&*tx).await.unwrap();
        let mut job = jobs.into_iter().next_back().unwrap().into_active_model();
        job.state = Set(podnest_db::kinds::JobState::Failed);
        job.error = Set(Some(why.into()));
        job.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// What `engine` does at the end of the job.
    async fn finish(&self) {
        let jobs = jobs::Entity::find().all(self.cx.db.read()).await.unwrap();
        let job = jobs.into_iter().rfind(|job| job.payload.0["handler"] == UPGRADE).unwrap();
        let upgrade: Upgrade = serde_json::from_value(job.payload.0.clone()).unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        upgrade.save_volume(&self.cx, &tx).await.unwrap();
        upgrade.finish(&self.cx, &tx).await.unwrap();
        let mut job = job.into_active_model();
        job.state = Set(podnest_db::kinds::JobState::Done);
        job.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn a_newer_version_leaves_a_way_back() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let [old, other_db] = ["Old", "Second"].map(|name| {
            let mut new = shop.create(name);
            new.version = Some("16".into());
            new
        });
        let other_db = shop.run(other_db).await.0.id;
        shop.id = shop.run(old).await.0.id;
        let id = shop.id.clone();
        let store = shop.store().await;
        let to = |version: &str| UpgradeDatabase::new(&*id, version, None, &*store);
        let row = async || {
            let mut all = databases::Entity::find().all(shop.cx.db.read()).await.unwrap();
            all.retain(|row| row.service_id == id);
            all.remove(0)
        };
        let used = async || {
            let service = services::Entity::find_by_id(&*id).one(shop.cx.db.read()).await.unwrap();
            volume_in_use(shop.cx.db.read(), &service.unwrap()).await.unwrap().id
        };
        let first = used().await;

        for (version, field_name) in [("15", "version"), ("latest", "version")] {
            assert_eq!(field(run(&shop.cx, &shop.team.admin, to(version)).await), field_name);
        }
        let same = run(&shop.cx, &shop.team.admin, to("16")).await;
        assert_eq!(same.unwrap_err().code(), "conflict");
        let member = run(&shop.cx, &shop.team.member, to("17")).await;
        assert_eq!(member.unwrap_err().code(), "forbidden");
        let nowhere = UpgradeDatabase::new(&*id, "17", None, "sto_other");
        assert_eq!(field(run(&shop.cx, &shop.team.admin, nowhere).await), "store_id");

        let event = shop.run(to("17")).await.1;
        // Nothing counts before engine is done, and there is nothing to undo yet.
        assert_eq!((row().await.version.as_str(), used().await), ("16", first.clone()));
        assert_eq!(shop.undo(&event).await.unwrap_err().code(), "conflict");
        let twice = run(&shop.cx, &shop.team.admin, to("18")).await;
        assert_eq!(twice.unwrap_err().code(), "conflict");
        // One at a time for a team, because it can take hours and others need the server too.
        let next = UpgradeDatabase::new(other_db, "17", None, &*store);
        let error = run(&shop.cx, &shop.team.admin, next).await.unwrap_err();
        assert!(error.public_message().contains("Another database"), "{error}");
        let backups = backups::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].expires_at.is_some());

        // It still runs, and if the update fails, it goes on.
        let shown = async || {
            let service = services::Entity::find_by_id(&*id).one(shop.cx.db.read()).await.unwrap();
            let mut all = overviews(shop.cx.db.read(), &[&service.unwrap()]).await.unwrap();
            let one = all.remove(&id).unwrap();
            (one.state, one.problem)
        };
        assert_eq!(shown().await, (State::Updating, None));
        shop.fail("It did not work.").await;
        assert_eq!(shown().await, (State::Running, Some("It did not work.".into())));

        shop.finish().await;
        let second = used().await;
        assert_ne!(second, first);
        assert_eq!(row().await.version, "17");
        assert_eq!(row().await.next_password_sealed, None);
        let service = async || {
            let service = services::Entity::find_by_id(&*id).one(shop.cx.db.read()).await.unwrap();
            service.unwrap()
        };
        let back = way_back(shop.cx.db.read(), &service().await).await.unwrap().unwrap();
        assert_eq!((back.volume_id.as_str(), back.version.as_str()), (&*first, "16"));

        // The old volume knows only the password from before.
        let old_password = row().await.password_sealed;
        shop.run(SetPassword::new(&*id, None).unwrap()).await;
        let new_password = row().await.next_password_sealed;
        // A restore that runs would put its data into the other volume.
        let restore = NewJob {
            kind: JobKind::Restore,
            payload: json!({ "handler": "test" }),
            server_id: service().await.server_id,
            group_key: Some(id.clone()),
            run_at_ms: 0,
        };
        let tx = shop.cx.db.begin_write().await.unwrap();
        let restore = queue::enqueue(&tx, restore).await.unwrap();
        tx.commit().await.unwrap();
        let back = GoBackToVersion { id: id.clone(), volume_id: first.clone() };
        let error = run(&shop.cx, &shop.team.admin, back).await.unwrap_err();
        assert!(error.public_message().contains("is restored"), "{error}");
        let tx = shop.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_by_id(restore).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let event = shop.run(GoBackToVersion { id: id.clone(), volume_id: first.clone() }).await.1;
        assert_eq!((row().await.version.as_str(), used().await), ("16", first.clone()));
        assert_eq!(row().await.password_sealed, old_password);
        assert_eq!(row().await.next_password_sealed, new_password);
        let last = jobs::Entity::find().all(shop.cx.db.read()).await.unwrap().pop().unwrap();
        assert_eq!(last.payload.0["handler"], APPLY);

        // And forward again.
        done(shop.undo(&event).await);
        assert_eq!((row().await.version.as_str(), used().await), ("17", second.clone()));
        assert_eq!(row().await.next_password_sealed, new_password);

        // In and out of the bin, the volume from before the update stays behind.
        shop.run(DeleteDatabase { id: id.clone() }).await;
        assert_eq!(used().await, second);
        shop.run(RestoreDatabase { id: id.clone() }).await;
        assert_eq!(used().await, second);
        let in_bin = shop.volumes().await.into_iter().find(|row| row.id == first).unwrap();
        assert!(in_bin.deleted_at.is_some());

        // The bin itself cannot bring it back beside the one in use.
        let restore = crate::areas::volumes::RestoreVolume { id: first.clone() };
        let error = run(&shop.cx, &shop.team.admin, restore).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        // Another database gets nothing of it.
        let other = shop.run(shop.create("Other")).await.0.id;
        let steal = GoBackToVersion { id: other, volume_id: first };
        let error = run(&shop.cx, &shop.team.admin, steal).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_certificate_names_the_address_that_people_use() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let named = async || {
            let found = connection(shop.cx.db.read(), &shop.id).await.unwrap().1;
            (found.certificate_names, found.certificate)
        };
        let slug = shop.rows().await.0.slug;
        let id = || shop.id.clone();
        let renew = |address: Option<&str>| RenewCertificate {
            id: id(),
            address: address.map(Into::into),
            dashboard: Some("panel.shop.test".into()),
        };
        let closed = run(&shop.cx, &shop.team.admin, renew(None)).await.unwrap_err();
        assert!(closed.public_message().contains("not open to the internet"), "{closed}");

        let dashboard = Some("panel.shop.test".to_owned());
        let open = SetPublicAccess {
            id: id(),
            enabled: true,
            port: None,
            tls: None,
            dashboard,
            allowed: None,
        };
        shop.run(open).await;
        let (names, first) = named().await;
        assert_eq!(names, [slug.as_str(), "panel.shop.test"]);
        // Programs get only the authority, and the database both.
        let chain = certificate(shop.cx.db.read(), &shop.id).await.unwrap().unwrap().chain;
        let first = first.unwrap();
        assert_eq!(first.matches("BEGIN").count(), 1);
        assert_eq!(chain.matches("BEGIN").count(), 2);
        assert!(chain.ends_with(&first));

        for wrong in ["localhost", "*.shop.test", "shop.test/db", ""] {
            assert_eq!(field(run(&shop.cx, &shop.team.admin, renew(Some(wrong))).await), "address");
        }
        let member = run(&shop.cx, &shop.team.member, renew(None)).await;
        assert_eq!(member.unwrap_err().code(), "forbidden");

        // The address of the server itself wins over the dashboard's.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let server = shop.rows().await.0.server_id;
        let server = servers::ActiveModel {
            id: Set(server),
            host: Set(Some("203.0.113.7".into())),
            ..Default::default()
        };
        server.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let before = Settings::read(&shop.rows().await.0).unwrap().restarted_at;
        shop.run(renew(Some("DB.shop.test"))).await;
        let (names, second) = named().await;
        assert_eq!(names, [slug.as_str(), "203.0.113.7", "db.shop.test"]);
        assert_ne!(second.unwrap(), first);
        assert_ne!(Settings::read(&shop.rows().await.0).unwrap().restarted_at, before);
        let records = audit_events::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert!(!format!("{records:?}").contains("PRIVATE KEY"));

        // With IPv6, as some write it.
        shop.run(renew(Some("[2001:DB8::1]"))).await;
        assert_eq!(named().await.0[2], "2001:db8::1");
    })
    .await;
}

#[tokio::test]
async fn a_database_is_emptied_and_gets_its_data_back() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        shop.id = shop.run(shop.create("Shop")).await.0.id;
        let id = shop.id.clone();
        let service = async || {
            let service = services::Entity::find_by_id(&*id).one(shop.cx.db.read()).await.unwrap();
            service.unwrap()
        };
        let used = async || volume_in_use(shop.cx.db.read(), &service().await).await.unwrap();
        // As `engine` does it when the database runs.
        let started = async || {
            let mut row = used().await.into_active_model();
            row.marker_id = Set(Some("mark_1".into()));
            let tx = shop.cx.db.begin_write().await.unwrap();
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let empty = || EmptyDatabase::new(&*id);
        let refused = async || run(&shop.cx, &shop.team.admin, empty()).await.unwrap_err();

        assert!(refused().await.public_message().contains("has not started"));
        started().await;
        let member = run(&shop.cx, &shop.team.member, empty()).await;
        assert_eq!(member.unwrap_err().code(), "forbidden");

        // A backup that waits would hold the empty database.
        let backup = crate::areas::backups::CreateBackup::new(&*id, &*shop.store().await);
        shop.run(backup).await;
        assert!(refused().await.public_message().contains("backup is made"));
        let tx = shop.cx.db.begin_write().await.unwrap();
        let made = jobs::Entity::delete_many().filter(jobs::Column::Kind.eq(JobKind::Backup));
        made.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let (first, before, row) = (used().await, service().await, shop.rows().await.1);
        let event = shop.run(empty()).await.1;
        let second = used().await;
        assert_ne!(second.id, first.id);
        assert_eq!(second.marker_id, None);
        // Only the data is another.
        let after = service().await;
        assert_eq!((&after.slug, &after.name), (&before.slug, &before.name));
        let now = databases::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert!(now.contains(&row));
        // Without this, `engine` would not see that anything is different.
        let [old, new] = [&before, &after].map(|row| Settings::read(row).unwrap());
        assert_ne!(new.restarted_at, old.restarted_at);
        let last = jobs::Entity::find().all(shop.cx.db.read()).await.unwrap().pop().unwrap();
        assert_eq!(last.payload.0["handler"], APPLY);

        // Twice would hide the data behind an empty volume.
        assert!(refused().await.public_message().contains("has not started"));
        started().await;
        let back = way_back(shop.cx.db.read(), &after).await.unwrap().unwrap();
        assert_eq!((&back.volume_id, &back.version), (&first.id, &row.version));
        shop.run(crate::areas::backups::CreateBackup::new(&*id, "sto_1")).await;
        let waits = shop.undo(&event).await.unwrap_err();
        assert!(waits.public_message().contains("backup is made"), "{waits}");
        let tx = shop.cx.db.begin_write().await.unwrap();
        let made = jobs::Entity::delete_many().filter(jobs::Column::Kind.eq(JobKind::Backup));
        made.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        done(shop.undo(&event).await);
        assert_eq!(used().await.id, first.id);
        let back = way_back(shop.cx.db.read(), &service().await).await.unwrap().unwrap();
        assert_eq!(back.volume_id, second.id);

        // Emptied twice, both are still there.
        let one = shop.run(empty()).await.1;
        started().await;
        shop.run(empty()).await;
        done(shop.undo(&one).await);
        assert_eq!(used().await.id, first.id);
    })
    .await;
}

#[tokio::test]
async fn a_file_is_not_emptied() {
    both(|db| async move {
        let (shop, _) = with_file(db).await;
        assert!(shop.refused(EmptyDatabase::new(&*shop.id)).await.contains("cannot be emptied"));
    })
    .await;
}

#[tokio::test]
async fn only_some_addresses_reach_a_database() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let server = shop.rows().await.0.server_id;
        let limited = async || limited_ports(shop.cx.db.read(), &server).await.unwrap();
        let open = |allowed: Option<&[&str]>| SetPublicAccess {
            id: shop.id.clone(),
            enabled: true,
            port: None,
            tls: None,
            dashboard: None,
            allowed: allowed.map(|all| all.iter().map(|one| (*one).to_owned()).collect()),
        };
        for wrong in ["shop.com", "10.0.0.0/33", "1.2.3", "203.0.113.7; drop"] {
            let refused = run(&shop.cx, &shop.team.owner, open(Some(&[wrong]))).await;
            assert_eq!(field(refused), "allowed_addresses", "{wrong}");
        }
        shop.run(open(None)).await;
        assert!(limited().await.is_empty(), "everybody, as before");
        assert!(shop.rows().await.0.settings.0.get("allowed").is_none());

        // It changes the firewall, so only the Owner of the first team can at first.
        let lacks_it = async |action: SetPublicAccess| {
            let refused = run(&shop.cx, &shop.team.admin, action).await.map(drop);
            let Err(Error::Forbidden { .. }) = &refused else { panic!("{refused:?}") };
            assert!(format!("{refused:?}").contains(LIST_PERMISSION), "{refused:?}");
        };
        let by_owner = async |action| done(run(&shop.cx, &shop.team.owner, action).await).1;
        lacks_it(open(Some(&["203.0.113.7"]))).await;
        assert!(limited().await.is_empty());
        let event = by_owner(open(Some(&["203.0.113.9/24", "2001:DB8::1"]))).await;
        let list = ["203.0.113.0/24", "2001:db8::1"].map(str::to_owned).to_vec();
        assert_eq!(limited().await, [(20_000, list.clone())].into());
        let shown = connection(shop.cx.db.read(), &shop.id).await.unwrap().1;
        assert_eq!(shown.allowed, list);
        // Other changes leave it alone, and a closed database needs no rules.
        shop.run(RestartDatabase { id: shop.id.clone() }).await;
        shop.run(open(None)).await;
        assert_eq!(limited().await.len(), 1);
        // Not wider, also in two steps, and not at another port.
        let close = || SetPublicAccess { enabled: false, ..open(None) };
        lacks_it(open(Some(&[]))).await;
        lacks_it(open(Some(&["203.0.113.0/24"]))).await;
        lacks_it(SetPublicAccess { port: Some(20_005), ..open(None) }).await;
        lacks_it(SetPublicAccess { allowed: Some(Vec::new()), ..close() }).await;
        assert_eq!(limited().await, [(20_000, list.clone())].into());
        // Not on another server either, which has a firewall of its own.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let second = servers::ActiveModel {
            id: Set("srv_2".into()),
            name: Set("Second".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("192.0.2.7".into())),
            status: Set(ONLINE.into()),
            ..Default::default()
        };
        servers::Entity::insert(second).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let to = || MoveService::new(&*shop.id, "srv_2");
        let engine_is_done = async || {
            let tx = shop.cx.db.begin_write().await.unwrap();
            jobs::Entity::delete_many().exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        engine_is_done().await;
        let refused = preview(&shop.cx, &shop.team.admin, to()).await.map(drop);
        assert!(format!("{refused:?}").contains(LIST_PERMISSION), "{refused:?}");
        preview(&shop.cx, &shop.team.owner, to()).await.unwrap();
        // Closing it is always possible.
        let closed = shop.run(close()).await.1;
        assert!(limited().await.is_empty());
        engine_is_done().await;
        preview(&shop.cx, &shop.team.admin, to()).await.unwrap();
        lacks_it(open(None)).await;
        let undone = shop.undo(&closed).await.map(drop);
        assert!(matches!(undone, Err(Error::Forbidden { .. })), "{undone:?}");
        let owner = &shop.team.owner;
        done(undo(&shop.cx, owner, &closed).await);
        assert_eq!(limited().await, [(20_000, list)].into());
        let undone = shop.undo(&event).await.map(drop);
        assert!(matches!(undone, Err(Error::Forbidden { .. })), "{undone:?}");
        done(undo(&shop.cx, owner, &event).await);
        assert!(limited().await.is_empty());
    })
    .await;
}
