use std::time::Duration;

use podnest_db::{
    Db,
    entities::{environments, jobs, settings},
    kinds::{DeployState, ScopeType},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, DbBackend, IntoActiveModel},
    testing::both,
    values::Json,
};

use super::*;
use crate::{
    Action, Outcome,
    areas::{
        compose::{ChangeCompose, CreateCompose, Stack},
        connections::CreateConnection,
        databases::{CreateDatabase, NewDatabase},
        deploys::{ApplyEnv, CreateDeploy, seal_env},
        env_vars::{
            ChangeEnvVar, ConnectDatabase, CreateEnvVar, DatabasePart, DeleteEnvVar,
            DisconnectDatabase, FromStore,
        },
        gpu::ChangeGpus,
        projects::CreateProject,
        services::{ChangeService, CreateService, SourceSpec},
        volumes::{ChangeVolume, CreateFile, CreateVolume, DeleteVolume, WriteConfigFile},
    },
    run,
    testing::Team,
    undo,
};
use podnest_db::kinds::{ConnectionKind, SourceKind};

struct Shop {
    db: Db,
    cx: Cx,
    team: Team,
    project: String,
    environment: String,
    app: String,
}

/// Kind, name, before and after.
type Seen = (PendingKind, String, Value, Value);

fn seen(all: &AllPending) -> Vec<Seen> {
    let value = |value: &Option<Value>| value.clone().unwrap_or_default();
    let one = |one: &Pending| (one.kind, one.name.clone(), value(&one.before), value(&one.after));
    all.changes.iter().map(one).collect()
}

fn one(kind: PendingKind, name: &str, before: Value, after: Value) -> Vec<Seen> {
    vec![(kind, name.into(), before, after)]
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

impl Shop {
    /// With an app that has a live version.
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db.clone()).await;
        let project = done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await).0.id;
        let environment = environments::Entity::find().one(db.read()).await.unwrap().unwrap().id;
        let mut app = CreateService::new(&environment, ServiceKind::App, "Site");
        app.source = Some(git("https://git.example/site.git"));
        let app = done(run(&cx, &team.owner, app).await).0.id;
        let shop = Self { db, cx, team, project, environment, app };
        shop.deploy().await;
        shop
    }

    async fn go<A: Action>(&self, action: A) -> (A::Output, String) {
        done(run(&self.cx, &self.team.owner, action).await)
    }

    async fn begin(&self) -> String {
        self.go(CreateDeploy::new(&self.app, None)).await.0.id
    }

    /// What `engine` does with a deploy, as far as the database sees it.
    async fn finish(&self, id: &str) {
        let row = deploys::Entity::find_by_id(id).one(self.db.read()).await.unwrap().unwrap();
        let mut env = open_env(&self.cx, &row).unwrap();
        for value in env.values_mut().filter(|value| value.store.is_some()) {
            value.store = None;
            value.value = "from the store".into();
        }
        for value in env.values_mut().filter(|value| value.database.is_some()) {
            value.value = "from the database".into();
        }
        let mut settings = row.settings.0.clone();
        if self.found().await.service.kind == ServiceKind::App {
            // The port of the image, and a file in the repository.
            settings["port"] = json!(3000);
            settings["health_path"] = json!("/from-podnest-toml");
        }
        let storage = storage_now(&self.cx, self.db.read(), &self.found().await).await;
        save_storage(&self.cx, &row, storage).await;
        let tx = self.db.begin_write().await.unwrap();
        let mut row = row.into_active_model();
        row.env_sealed = Set(Some(seal_env(&self.cx, id, &env).unwrap()));
        row.settings = Set(Json(settings));
        row.state = Set(DeployState::Ready);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        self.make_live(id).await;
        // Records come after the version, as they do with a clock that runs.
        self.team.clock.advance(Duration::from_secs(60));
    }

    async fn make_live(&self, id: &str) {
        let tx = self.db.begin_write().await.unwrap();
        let mut service = self.found().await.service.into_active_model();
        service.live_deploy_id = Set(Some(id.to_owned()));
        service.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn deploy(&self) -> String {
        let id = self.begin().await;
        self.finish(&id).await;
        id
    }

    async fn found(&self) -> Found {
        Found::find_active(self.db.read(), &self.app).await.unwrap()
    }

    async fn pending(&self) -> AllPending {
        find(&self.cx, self.db.read(), &self.found().await).await.unwrap()
    }

    async fn seen(&self) -> Vec<Seen> {
        seen(&self.pending().await)
    }

    async fn set(&self, name: &str, value: Value) -> String {
        let mut change = ChangeService::new(&self.app);
        change.settings = [(name.to_owned(), value)].into();
        self.go(change).await.1
    }

    fn var(&self, name: &str, value: &str, secret: bool) -> CreateEnvVar {
        let mut var = CreateEnvVar::new(ScopeType::Service, &self.app, name, value.into());
        var.secret = secret;
        var
    }
}

fn git(repo: &str) -> SourceSpec {
    SourceSpec { repo: Some(repo.into()), ..SourceSpec::of(SourceKind::Git) }
}

const NOTHING: Vec<Seen> = Vec::new();

#[tokio::test]
async fn what_engine_writes_into_a_version_is_no_change() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let all = shop.pending().await;
        assert_eq!((seen(&all), all.complete), (NOTHING, true));
        assert_eq!(all.live_deploy_id, shop.found().await.service.live_deploy_id);
        // Said, but the same as the default. A setting that is new in Podnest looks like this.
        shop.set("memory_mb", json!(512)).await;
        assert_eq!(shop.seen().await, NOTHING);
        // They count at once.
        shop.set("undo_on_errors", json!(true)).await;
        shop.set("deploy_by_hand", json!(true)).await;
        assert_eq!(shop.seen().await, NOTHING);
    })
    .await;
}

#[tokio::test]
async fn a_setting_waits_until_a_deploy_with_it_is_live() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let first = shop.found().await.service.live_deploy_id.unwrap();
        let event = shop.set("memory_mb", json!(1024)).await;
        let waits = one(PendingKind::Setting, "memory_mb", json!(512), json!(1024));
        assert_eq!(shop.seen().await, waits);

        // Taken back, and nothing waits.
        let event = done(undo(&shop.cx, &shop.team.owner, &event).await).1;
        assert_eq!(shop.seen().await, NOTHING);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();

        shop.set("docker", json!({ "init": true })).await;
        let init = one(PendingKind::Setting, "docker.init", Value::Null, json!(true));
        assert_eq!(shop.seen().await, [init, waits.clone()].concat());

        let second = shop.begin().await;
        assert!(shop.pending().await.on_its_way);
        shop.set("port", json!(4000)).await;
        assert!(!shop.pending().await.on_its_way);
        shop.finish(&second).await;
        let port = one(PendingKind::Setting, "port", Value::Null, json!(4000));
        assert_eq!(shop.seen().await, port);

        // Going back shows what this version does not have.
        shop.make_live(&first).await;
        assert_eq!(shop.seen().await.len(), 3);
    })
    .await;
}

#[tokio::test]
async fn only_env_vars_that_no_build_uses_need_no_build() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let refused = async |text: &str| {
            let answer = run(&shop.cx, &shop.team.owner, ApplyEnv::new(&shop.app)).await;
            let Err(error) = answer else { panic!("it was not refused: {text}") };
            assert!(error.public_message().contains(text), "{error}");
        };
        refused("No env var has changed").await;
        let live = shop.found().await.service.live_deploy_id.unwrap();
        let tx = shop.db.begin_write().await.unwrap();
        let image = Set(Some("podnest-app/site:1".to_owned()));
        let row = deploys::ActiveModel { id: Set(live.clone()), image, ..Default::default() };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let mut color = shop.var("COLOR", "blue", true);
        color.build_time = false;
        let first = shop.go(color).await.0.id;
        assert_eq!(shop.pending().await.needs_build, None);
        for (name, build_time, why) in
            [("API", true, "The build uses an env var"), ("PORT", false, "The port of the app")]
        {
            let mut var = shop.var(name, "x", false);
            var.build_time = build_time;
            let id = shop.go(var).await.0.id;
            refused(why).await;
            shop.go(DeleteEnvVar { id }).await;
        }
        let event = shop.set("memory_mb", json!(1024)).await;
        refused("Not only env vars").await;
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();

        let id = shop.go(ApplyEnv::new(&shop.app)).await.0.id;
        let row = deploys::Entity::find_by_id(&id).one(shop.db.read()).await.unwrap().unwrap();
        assert_eq!(row.settings.0["health_path"], "/from-podnest-toml");
        assert_eq!(open_env(&shop.cx, &row).unwrap()["COLOR"].value.expose(), "blue");
        assert!(shop.pending().await.on_its_way);
        // It would take the place of the one that waits, which can have new code.
        refused("not over yet").await;
        shop.finish(&id).await;
        assert_eq!(shop.seen().await, NOTHING);
        shop.go(DeleteEnvVar { id: first }).await;
        assert_eq!(shop.seen().await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn another_place_of_the_code_waits() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut change = ChangeService::new(&shop.app);
        let mut source = git("https://git.example/site.git");
        source.watch_paths = vec!["src".into()];
        change.source = Some(source.clone());
        shop.go(change).await;
        assert_eq!(shop.seen().await, NOTHING);

        source.branch = Some("next".into());
        let mut change = ChangeService::new(&shop.app);
        change.source = Some(source);
        shop.go(change).await;
        let branch = one(PendingKind::Source, "branch", Value::Null, json!("next"));
        let all = shop.pending().await;
        assert_eq!(seen(&all), branch);
        let by = all.changes[0].by.as_ref().unwrap();
        assert_eq!(by.actor_id.as_ref(), Some(&shop.team.owner.id));
        shop.deploy().await;
        assert_eq!(shop.seen().await, NOTHING);
    })
    .await;
}

#[tokio::test]
async fn env_vars_of_every_level_wait() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut above = CreateEnvVar::new(ScopeType::Project, &shop.project, "NAME", "one".into());
        above.secret = false;
        let above = shop.go(above).await.0.id;
        let added = one(PendingKind::EnvVar, "NAME", Value::Null, json!("one"));
        assert_eq!(shop.seen().await, added);
        shop.deploy().await;
        assert_eq!(shop.seen().await, NOTHING);

        let mut change = ChangeEnvVar::new(&above);
        change.value = Some("two".into());
        shop.go(change).await;
        let changed = one(PendingKind::EnvVar, "NAME", json!("one"), json!("two"));
        assert_eq!(shop.seen().await, changed);

        // The app's own one hides that of the project.
        let own = shop.go(shop.var("NAME", "one", false)).await.0.id;
        assert_eq!(shop.seen().await, NOTHING);
        shop.go(DeleteEnvVar { id: own }).await;
        shop.go(DeleteEnvVar { id: above }).await;
        let all = shop.pending().await;
        let removed = one(PendingKind::EnvVar, "NAME", json!("one"), Value::Null);
        assert_eq!(seen(&all), removed);
        assert_eq!(all.changes[0].change, PendingChangeKind::Removed);
        assert!(all.changes[0].by.is_some());

        // Whether builds get it counts too.
        shop.deploy().await;
        let id = shop.go(shop.var("AT_BUILD", "x", false)).await.0.id;
        shop.deploy().await;
        let mut change = ChangeEnvVar::new(&id);
        change.build_time = Some(false);
        shop.go(change).await;
        assert_eq!(shop.seen().await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_value_that_uses_others_is_compared_as_it_was_typed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let host = CreateEnvVar::new(ScopeType::Project, &shop.project, "HOST", "hunter2".into());
        let host = shop.go(host).await.0.id;
        shop.go(shop.var("URL", "http://${{HOST}}", false)).await;
        let id = shop.begin().await;
        let row = deploys::Entity::find_by_id(&id).one(shop.db.read()).await.unwrap().unwrap();
        let mut env = open_env(&shop.cx, &row).unwrap();
        // What `engine` does when it starts.
        crate::areas::env_vars::fill_others(&mut env).unwrap();
        assert_eq!(env["URL"].value.expose(), "http://hunter2");
        // The project's one is a secret, so this is one too.
        assert!(env["URL"].secret);
        let mut row = row.into_active_model();
        row.env_sealed = Set(Some(crate::areas::deploys::seal_env(&shop.cx, &id, &env).unwrap()));
        let tx = shop.db.begin_write().await.unwrap();
        deploys::Entity::update(row).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.finish(&id).await;
        assert_eq!(shop.seen().await, NOTHING);

        // Only the one that changed is named.
        let mut change = ChangeEnvVar::new(&host);
        change.value = Some("hunter3".into());
        shop.go(change).await;
        let all = shop.pending().await;
        let names: Vec<_> = all.changes.iter().map(|one| &*one.name).collect();
        assert_eq!(names, ["HOST"]);
        // A name that is gone stops the next deploy, and not this page.
        shop.go(DeleteEnvVar { id: host }).await;
        assert_eq!(shop.pending().await.changes.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_secret_only_shows_that_it_changed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let key = shop.go(shop.var("KEY", "hunter2-old", true)).await.0.id;
        let plain = shop.go(shop.var("PLAIN", "hunter2-seen", false)).await.0.id;
        shop.deploy().await;
        let mut change = ChangeEnvVar::new(&key);
        change.value = Some("hunter2-new".into());
        shop.go(change).await;
        // Made secret, because somebody wrote a password into it.
        let mut change = ChangeEnvVar::new(&plain);
        change.value = Some("hunter2-hidden".into());
        change.secret = Some(true);
        shop.go(change).await;
        shop.go(shop.var("MORE", "hunter2-more", true)).await;
        let all = shop.pending().await;
        assert!(!format!("{all:?}").contains("hunter2"), "{all:?}");
        let names: Vec<_> = all.changes.iter().map(|one| (&*one.name, one.secret)).collect();
        assert_eq!(names, [("KEY", true), ("MORE", true), ("PLAIN", true)]);

        // Nothing that is kept beside a deploy can be read or guessed without the key.
        let rows = podnest_db::entities::settings::Entity::find().all(shop.db.read()).await;
        for row in rows.unwrap() {
            if row.key.starts_with("asked_with:") || row.key.starts_with("storage_of:") {
                let text = row.value.unwrap().0;
                assert!(text.as_str().unwrap().starts_with("v1:"), "{text}");
            }
        }
        let deploy = deploys::Entity::find_by_id(all.live_deploy_id.unwrap());
        let deploy = deploy.one(shop.db.read()).await.unwrap().unwrap();
        let asked = kept::asked(&shop.cx, shop.db.read(), &deploy).await.unwrap().unwrap();
        assert!(!json!(asked).to_string().contains("hunter2"));
    })
    .await;
}

#[tokio::test]
async fn a_value_in_a_secret_store_is_not_compared_but_its_place_is() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let fields = [("url", "https://store.example.com"), ("token", "hunter2")];
        let fields = fields.map(|(name, value)| (name.to_owned(), Some(value.into())));
        let new = CreateConnection::new(
            shop.team.id.clone(),
            ConnectionKind::Secrets,
            "vault".to_owned(),
            "Vault".to_owned(),
            fields.into(),
        );
        let vault = shop.go(new).await.0.id;
        let at = |path: &str| FromStore { connection_id: vault.clone(), path: path.into() };
        let var = CreateEnvVar::from_store(ScopeType::Service, &shop.app, "KEY", at("shop#A"));
        let var = shop.go(var).await.0.id;
        assert_eq!(shop.seen().await.len(), 1);
        assert_eq!(shop.pending().await.not_compared, [""; 0]);
        shop.deploy().await;
        let all = shop.pending().await;
        assert_eq!((seen(&all), &all.not_compared[..]), (NOTHING, &["KEY".to_owned()][..]));

        let mut change = ChangeEnvVar::new(&var);
        change.store = Some(at("shop#B"));
        shop.go(change).await;
        assert_eq!(shop.seen().await, one(PendingKind::EnvVar, "KEY", Value::Null, Value::Null));
        shop.deploy().await;
        assert_eq!(shop.seen().await, NOTHING);
    })
    .await;
}

#[tokio::test]
async fn a_connection_to_a_database_waits_and_never_shows_what_it_gives() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: crate::LOCAL_SERVER.into(),
            name: "db".into(),
            engine: "postgres".into(),
            ..Default::default()
        });
        let database = shop.go(new.unwrap()).await.0.id;
        let host = [("DB_HOST", DatabasePart::Host)];
        shop.go(ConnectDatabase::new(&shop.app, &database, host)).await;
        let waits = one(PendingKind::EnvVar, "DB_HOST", Value::Null, Value::Null);
        assert_eq!(shop.seen().await, waits);
        shop.deploy().await;
        assert_eq!(shop.seen().await, NOTHING);
        shop.go(DisconnectDatabase::new(&shop.app, &database)).await;
        assert_eq!(shop.seen().await, waits);
    })
    .await;
}

#[tokio::test]
async fn a_volume_waits_until_the_container_is_made_again() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let restart = async || {
            let found = shop.found().await;
            let live = found.service.live_deploy_id.clone().unwrap();
            let live = deploys::Entity::find_by_id(live).one(shop.db.read()).await.unwrap();
            let storage = storage_now(&shop.cx, shop.db.read(), &found).await;
            save_storage(&shop.cx, &live.unwrap(), storage).await;
        };
        let volume = shop.go(CreateVolume::new(&shop.app, "data", "/data")).await.0.id;
        let file = CreateFile::new(&shop.app, "conf", "/app/conf", "password=hunter2".into());
        let file = shop.go(file).await.0.id;
        shop.go(ChangeGpus { service_id: shop.app.clone(), count: 1 }).await;
        let mut added = one(PendingKind::Volume, "data", Value::Null, json!("/data"));
        added.extend(one(PendingKind::Volume, "conf", Value::Null, json!("/app/conf")));
        added.extend(one(PendingKind::Setting, "gpus", json!(0), json!(1)));
        let all = shop.pending().await;
        assert_eq!(seen(&all), added);
        assert!(all.changes.iter().all(|one| one.by.is_some()), "{all:?}");
        restart().await;
        assert_eq!(shop.seen().await, NOTHING);

        // Another name changes nothing for the app.
        let change = |name: Option<&str>, path: Option<&str>| ChangeVolume {
            service_id: shop.app.clone(),
            id: volume.clone(),
            name: name.map(Into::into),
            mount_path: path.map(Into::into),
            owner: None,
        };
        shop.go(change(Some("files"), None)).await;
        assert_eq!(shop.seen().await, NOTHING);
        shop.go(change(None, Some("/files"))).await;
        let moved = one(PendingKind::Volume, "files", json!("/data"), json!("/files"));
        assert_eq!(shop.seen().await, moved);
        restart().await;

        let owner = Some("1000".to_owned());
        shop.go(ChangeVolume { owner, ..change(None, None) }).await;
        let given = one(PendingKind::Volume, "files", json!("/files"), json!("/files"));
        assert_eq!(shop.seen().await, given);
        restart().await;
        assert_eq!(shop.seen().await, NOTHING);

        let text = "password=hunter3".into();
        shop.go(WriteConfigFile { service_id: shop.app.clone(), id: file.clone(), content: text })
            .await;
        let all = shop.pending().await;
        assert_eq!(all.changes.len(), 1);
        assert!(!format!("{all:?}").contains("hunter"));
        restart().await;
        shop.go(DeleteVolume { service_id: shop.app.clone(), id: volume.clone() }).await;
        assert_eq!(
            shop.seen().await,
            one(PendingKind::Volume, "files", json!("/files"), Value::Null)
        );
    })
    .await;
}

#[tokio::test]
async fn a_version_from_before_this_was_kept_only_says_its_env_vars() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let tx = shop.db.begin_write().await.unwrap();
        for start in ["asked_with:", "storage_of:"] {
            podnest_db::entities::settings::Entity::delete_many()
                .filter(podnest_db::entities::settings::Column::Key.starts_with(start))
                .exec(&*tx)
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        shop.set("memory_mb", json!(1024)).await;
        shop.go(shop.var("NAME", "one", false)).await;
        let all = shop.pending().await;
        assert_eq!(seen(&all), one(PendingKind::EnvVar, "NAME", Value::Null, json!("one")));
        assert!(!all.complete);
    })
    .await;
}

#[tokio::test]
async fn a_damaged_setting_does_not_stop_a_deploy() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let file = CreateFile::new(&shop.app, "conf", "/app/conf", "x".into());
        shop.go(file).await;
        let tx = shop.db.begin_write().await.unwrap();
        podnest_db::entities::settings::Entity::delete_many()
            .filter(podnest_db::entities::settings::Column::Key.starts_with("file:"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let found = shop.found().await;
        let storage = storage_now(&shop.cx, shop.db.read(), &found).await;
        assert!(storage.is_err());
        let live = found.service.live_deploy_id.clone().unwrap();
        let live = deploys::Entity::find_by_id(live).one(shop.db.read()).await.unwrap().unwrap();
        save_storage(&shop.cx, &live, storage).await;
        // It forgot what is not true any more.
        assert!(kept::storage(&shop.cx, shop.db.read(), &live).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn the_file_of_a_compose_project_only_shows_that_it_changed() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let text = |key: &str| {
            format!("services: {{ web: {{ image: nginx, environment: {{ KEY: {key} }} }} }}")
        };
        let stack = Stack::new(text("hunter2"));
        let new = CreateCompose::new(&shop.environment, "Stack", stack);
        shop.app = shop.go(new).await.0.id;
        shop.deploy().await;
        let all = shop.pending().await;
        assert_eq!((seen(&all), all.complete), (NOTHING, true));

        let mut change = ChangeCompose::new(&shop.app);
        change.compose = Some(text("hunter3").into());
        change.memory_mb = Some(2048);
        shop.go(change).await;
        let all = shop.pending().await;
        assert!(!format!("{all:?}").contains("hunter"));
        let mut wanted = one(PendingKind::Setting, "memory_mb", json!(1024), json!(2048));
        wanted.extend(one(PendingKind::File, "compose_file", Value::Null, Value::Null));
        assert_eq!(seen(&all), wanted);
        assert!(all.changes.iter().all(|one| one.by.is_some()), "{all:?}");
        shop.deploy().await;
        assert_eq!(shop.seen().await, NOTHING);
    })
    .await;
}

#[tokio::test]
async fn nothing_waits_without_a_live_version() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let app = CreateService::new(&shop.environment, ServiceKind::App, "New");
        shop.app = shop.go(app).await.0.id;
        assert_eq!(shop.pending().await, AllPending::default());
    })
    .await;
}

#[test]
fn a_sealed_setting_only_shows_that_it_changed() {
    let settings = |text: &str| BTreeMap::from([("dockerfile".to_owned(), json!(text))]);
    let shown = differences(PendingKind::Setting, &settings("sealed-a"), &settings("sealed-b"));
    let [change] = &shown[..] else { panic!("{shown:?}") };
    assert_eq!((change.change, change.secret), (PendingChangeKind::Changed, true));
    assert!(!format!("{shown:?}").contains("sealed-"), "{shown:?}");
}

#[tokio::test]
async fn a_deploy_goes_on_if_the_database_refuses_its_note() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let rule = if shop.db.read().get_database_backend() == DbBackend::Postgres {
            "ALTER TABLE settings ADD CHECK (key NOT LIKE 'asked_with:%') NOT VALID"
        } else {
            "CREATE TRIGGER refuse BEFORE INSERT ON settings WHEN NEW.key LIKE 'asked_with:%' \
             BEGIN SELECT RAISE(ABORT, 'refused'); END"
        };
        let tx = shop.db.begin_write().await.unwrap();
        tx.execute_unprepared(rule).await.unwrap();
        tx.commit().await.unwrap();
        let id = shop.begin().await;
        let row = deploys::Entity::find_by_id(&id).one(shop.db.read()).await.unwrap().unwrap();
        assert!(kept::asked(&shop.cx, shop.db.read(), &row).await.unwrap().is_none());
        let jobs = jobs::Entity::find().all(shop.db.read()).await.unwrap();
        assert!(jobs.iter().any(|job| job.payload.0.to_string().contains(&id)));
    })
    .await;
}

#[tokio::test]
async fn only_the_notes_of_the_last_versions_stay() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let first = shop.found().await.service.live_deploy_id.unwrap();
        let mut second = String::new();
        for number in 0..kept::NOTES_KEPT + 2 {
            let id = shop.deploy().await;
            // Somebody went back to the first one each time.
            shop.make_live(&first).await;
            if number == 0 {
                second = id;
            }
        }
        let keys = settings::Entity::find().all(shop.db.read()).await.unwrap();
        let notes = |id: &str| keys.iter().filter(|row| row.key.contains(id)).count();
        assert_eq!((notes(&first), notes(&second)), (2, 0));
        assert!(notes(&shop.app) <= 2 * (kept::NOTES_KEPT as usize + 1));
    })
    .await;
}
