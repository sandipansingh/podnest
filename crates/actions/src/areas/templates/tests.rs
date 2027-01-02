use std::collections::BTreeSet;

use podnest_core::{Error, Result, Secret};
use podnest_db::{
    Db,
    entities::*,
    kinds::{ConnectionKind, DeployState, JobState, ScopeType, ServerKind, ServiceKind, StoreKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

use super::{
    memory::{give_at_least, total_of_next},
    *,
};
use crate::{
    Action, Actor, ActorKind, Change, Cx, Outcome,
    areas::{
        backups::{ByTime, ChangePlan, CreateStore, PlanEdit},
        compose::{Project, Shares, Stack, StackSettings, page_addresses},
        connections::{CreateConnection, DeleteConnection},
        deploys::{Rollback, open_env},
        domains::CreateDomain,
        env_vars::{ChangeEnvVar, CreateEnvVar, open},
        projects::CreateProject,
        servers::ONLINE,
        teams::limits::{Amounts, ChangeLimit, CreateLimit, NewAmounts},
    },
    preview, run,
    testing::Team,
    undo,
};

const COMPOSE: &str = "services:\n  app:\n    image: blog:IMAGE\n    environment:\n      KEY: ${KEY}\n      URL: ${URL}\n    volumes: ['./files/app.conf:/app.conf']\n    ports: ['2222:22']\n";

fn blog(version: &str, more: Value) -> Definition {
    let mut variables = json!([
        { "name": "HOST", "make": "domain" },
        { "name": "KEY", "make": "password" },
        { "name": "URL", "value": "https://${HOST}/v" },
        { "name": "MAIL", "make": "input", "required": true },
    ]);
    variables[2]["value"] = json!(format!("https://${{HOST}}/{version}"));
    variables.as_array_mut().unwrap().extend(more.as_array().unwrap().clone());
    let definition = json!({
        "slug": "blog", "name": "Blog", "version": version, "needs": ["ports"],
        "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
        "variables": variables,
        "files": [{ "path": "app.conf", "content": "key=${KEY} $x" }],
        "web": [{ "service": "app", "port": 80, "domain": "HOST" }],
        "compose": COMPOSE.replace("IMAGE", version),
    });
    Definition::read(&definition.to_string()).unwrap()
}

struct Install {
    cx: Cx,
    team: Team,
    environment: String,
}

impl Install {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap();
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap().id;
        let install = Self { cx, team, environment };
        install.list(&blog("1", json!([]))).await;
        install
    }

    /// Puts this version in the list, in place of the one before.
    async fn list(&self, template: &Definition) {
        let tx = self.cx.db.begin_write().await.unwrap();
        templates::Entity::delete_many().exec(&*tx).await.unwrap();
        templates::Entity::insert(templates::ActiveModel {
            id: Set(template_id(&template.slug)),
            slug: Set(template.slug.clone()),
            name: Set(template.name.clone()),
            version: Set(template.version.clone()),
            source: Set("https://example.com".into()),
            license: Set("MIT".into()),
            definition: Set(serde_json::to_string(template).unwrap()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    fn action(&self) -> InstallTemplate {
        let mut action = InstallTemplate::new(&self.cx, "blog", &self.environment, "My Blog");
        action.variables.insert("MAIL".into(), "me@example.com".into());
        action.apps_domain = Some("apps.test".into());
        action
    }

    async fn installed(&self) -> (Installed, String) {
        done(run(&self.cx, &self.team.admin, self.action()).await)
    }

    async fn update(&self, id: &str) -> Result<Outcome<crate::Ref>> {
        let mut action = UpdateTemplateService::new(&self.cx, id);
        action.apps_domain = Some("apps.test".into());
        run(&self.cx, &self.team.admin, action).await
    }

    async fn plan_of_update(&self, id: &str) -> Change {
        let mut action = UpdateTemplateService::new(&self.cx, id);
        action.free_mb = Some(1000);
        preview(&self.cx, &self.team.admin, action).await.unwrap()
    }

    async fn service(&self) -> services::Model {
        services::Entity::find().one(self.cx.db.read()).await.unwrap().unwrap()
    }

    /// The env of the last version.
    async fn env(&self) -> Values {
        let last = deploys::Entity::find().order_by_desc(deploys::Column::Number);
        let last = last.one(self.cx.db.read()).await.unwrap().unwrap();
        let env = open_env(&self.cx, &last).unwrap();
        env.into_iter().map(|(name, value)| (name, value.value)).collect()
    }

    async fn vars(&self) -> Vec<env_vars::Model> {
        let rows = env_vars::Entity::find().order_by_asc(env_vars::Column::Name);
        rows.all(self.cx.db.read()).await.unwrap()
    }

    async fn var(&self, name: &str) -> env_vars::Model {
        self.vars().await.into_iter().find(|row| row.name == name).unwrap()
    }

    async fn set(&self, name: &str, value: &str) {
        let mut change = ChangeEnvVar::new(self.var(name).await.id);
        change.value = Some(value.into());
        run(&self.cx, &self.team.admin, change).await.unwrap();
    }

    /// Does the part of `engine`: the last version is live now.
    async fn goes_live(&self) {
        let last = deploys::Entity::find().order_by_desc(deploys::Column::Number);
        let last = last.one(self.cx.db.read()).await.unwrap().unwrap();
        let version = self.jobs().await.last().unwrap()["version"].as_str().unwrap().to_owned();
        let tx = self.cx.db.begin_write().await.unwrap();
        let mut service = self.service().await.into_active_model();
        service.live_deploy_id = Set(Some(last.id));
        service.version = Set(Some(version));
        service.update(&*tx).await.unwrap();
        deploys::Entity::update_many()
            .set(deploys::ActiveModel { state: Set(DeployState::Ready), ..Default::default() })
            .exec(&*tx)
            .await
            .unwrap();
        jobs::Entity::update_many()
            .set(jobs::ActiveModel { state: Set(JobState::Done), ..Default::default() })
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// The jobs that start a version.
    async fn jobs(&self) -> Vec<Value> {
        let rows = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let rows = rows.all(self.cx.db.read()).await.unwrap();
        rows.into_iter().map(|job| job.payload.0).filter(|job| job["handler"] == START).collect()
    }
}

/// A blog with a volume in place of the file.
fn with_data(version: &str) -> Definition {
    let mut template = blog(version, json!([]));
    template.compose = template.compose.replace("'./files/app.conf:/app.conf'", "'data:/data'");
    template.compose += "volumes: { data: {} }\n";
    template
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn error<T>(result: Result<T>) -> Error {
    result.err().expect("an error")
}

#[tokio::test]
async fn installing_saves_a_version_and_a_job() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (made, event) = install.installed().await;
        let service = install.service().await;
        assert_eq!((service.kind, &*service.slug), (ServiceKind::Template, "my-blog"));
        assert_eq!(service.version.as_deref(), Some("1"));
        assert_eq!(
            service.settings.0,
            json!({ "template": "blog", "total_memory_mb": 1024, "total_cpu_milli": null })
        );
        assert_eq!(service.live_deploy_id, None);

        let env = install.env().await;
        assert_eq!(env["MAIL"].expose(), "me@example.com");
        assert_eq!(env["HOST"].expose(), "my-blog.apps.test");
        assert_eq!(env["URL"].expose(), "https://my-blog.apps.test/1");
        // Shown once to the person, but not in what is saved or sent on.
        assert_eq!(made.made.keys().collect::<Vec<_>>(), ["KEY"]);
        assert_eq!(made.made["KEY"], env["KEY"]);
        assert_eq!(serde_json::to_value(&made).unwrap(), json!({ "id": service.id }));

        let vars = install.vars().await;
        let vars: Vec<_> = vars.iter().map(|row| (&*row.name, row.secret)).collect();
        assert_eq!(vars, [("HOST", false), ("KEY", true), ("MAIL", false), ("URL", true)]);

        let deploy = deploys::Entity::find().one(install.cx.db.read()).await.unwrap().unwrap();
        assert_eq!((deploy.number, deploy.state), (1, DeployState::Queued));
        let settings = StackSettings::read(&deploy.settings.0).unwrap();
        assert!(settings.open_ports && settings.server_folders.is_empty());
        assert_eq!((settings.web.len(), settings.web[0].port), (1, 80));
        let content = settings.open(&install.cx, &service.id).unwrap();
        let key = env["KEY"].expose();
        assert_eq!(content.files["files/app.conf"].expose(), format!("key={key} $x"));
        let job = json!({
            "handler": START, "service_id": service.id, "deploy_id": deploy.id, "version": "1",
        });
        assert_eq!(install.jobs().await, [job]);

        let events = audit_events::Entity::find().all(install.cx.db.read()).await.unwrap();
        let text = format!("{events:?} {:?}", deploy.settings);
        assert!(!text.contains(key) && !text.contains("me@example.com"));

        done(undo(&install.cx, &install.team.admin, &event).await);
        assert!(install.service().await.deleted_at.is_some());
    })
    .await;
}

/// A page and an API at one address, as Rybbit has them.
fn two_parts(version: &str) -> Definition {
    let mut template = blog(version, json!([]));
    template.compose = format!(
        "services:\n  api: {{ image: 'api:{version}' }}\n  front: {{ image: 'front:{version}' }}\n"
    );
    template.files = Vec::new();
    let web = json!([
        { "service": "api", "port": 3001, "domain": "HOST", "path": "/api", "strip": true },
        { "service": "front", "port": 3002, "domain": "HOST" },
    ]);
    template.web = serde_json::from_value(web).unwrap();
    template
}

#[tokio::test]
async fn parts_of_a_service_share_one_address() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.list(&two_parts("1")).await;
        let (made, _) = install.installed().await;
        assert_eq!(install.env().await["HOST"].expose(), "my-blog.apps.test");
        let pages = async || {
            let last = deploys::Entity::find().order_by_desc(deploys::Column::Number);
            let last = last.one(install.cx.db.read()).await.unwrap().unwrap();
            StackSettings::read(&last.settings.0).unwrap().web
        };
        let web = pages().await;
        let named: Vec<_> = web.iter().map(|web| (&*web.service, &*web.path)).collect();
        assert_eq!(named, [("front", "/"), ("api", "/api")]);
        let shares = Shares { service: "front".into(), port: 3002, strip: true };
        assert_eq!((&web[0].shares, &web[1].shares), (&None, &Some(shares)));
        let addresses = page_addresses("my-blog", "apps.test", &web);
        assert_eq!(addresses[0].as_deref(), Some("my-blog.apps.test"));

        install.goes_live().await;
        let again = error(install.update(&made.id).await);
        assert!(again.public_message().contains("newest version"), "{again}");

        // An installation from before this existed gets it with an update to the same version.
        let last = deploys::Entity::find().order_by_desc(deploys::Column::Number);
        let last = last.one(install.cx.db.read()).await.unwrap().unwrap();
        let mut settings = last.settings.0.clone();
        settings["web"] = json!([
            { "service": "api", "port": 3001, "path": "/api" },
            { "service": "front", "port": 3002, "path": "/" },
        ]);
        let tx = install.cx.db.begin_write().await.unwrap();
        let mut old = last.into_active_model();
        old.settings = Set(Json(settings));
        old.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        done(install.update(&made.id).await);
        assert_eq!(pages().await, web);
    })
    .await;
}

#[tokio::test]
async fn an_own_domain_becomes_the_main_address() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (made, _) = install.installed().await;
        install.goes_live().await;
        let (cx, admin) = (&install.cx, &install.team.admin);
        let action = |host: &str| {
            let mut action = ChangeTemplateAddress::new(&made.id, host);
            action.apps_domain = Some("apps.test".into());
            action
        };
        let now = async || {
            let env = install.env().await;
            (env["HOST"].expose().to_owned(), env["URL"].expose().to_owned())
        };
        let refused = async |host: &str| {
            error(run(cx, admin, action(host)).await).public_message().to_owned()
        };
        assert!(refused("shop.com").await.contains("Add this domain"));
        let added = CreateDomain::new(made.id.clone(), "shop.com");
        let domain = done(run(cx, admin, added).await).0.id;
        assert!(refused("shop.com").await.contains("does not lead here yet"));
        let change_domain = async |new: domains::ActiveModel| {
            let tx = cx.db.begin_write().await.unwrap();
            let row = domains::ActiveModel { id: Set(domain.clone()), ..new };
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        change_domain(domains::ActiveModel { status: Set("active".into()), ..Default::default() })
            .await;
        change_domain(domains::ActiveModel { path: Set("/blog".into()), ..Default::default() })
            .await;
        assert!(refused("shop.com").await.contains("whole service"));
        change_domain(domains::ActiveModel { path: Set("/".into()), ..Default::default() }).await;
        assert!(refused("my-blog.apps.test").await.contains("already"));

        let change = preview(cx, admin, action("Shop.com ")).await.unwrap();
        assert_eq!(change.before["main_address"], Value::Null);
        assert_eq!(change.after["main_address"], "shop.com");
        let (_, event) = done(run(cx, admin, action("shop.com")).await);
        let wanted = ("shop.com".to_owned(), "https://shop.com/1".to_owned());
        assert_eq!(now().await, wanted);
        let job = install.jobs().await.pop().unwrap();
        assert_eq!((&job["service_id"], install.jobs().await.len()), (&json!(made.id), 2));
        let settings = TemplateSettings::of(&install.service().await).unwrap();
        assert_eq!(settings.main_addresses["HOST"], "shop.com");
        assert!(settings.own.is_empty());

        // Later versions keep it.
        install.goes_live().await;
        install.list(&blog("2", json!([]))).await;
        done(install.update(&made.id).await);
        assert_eq!(now().await, ("shop.com".to_owned(), "https://shop.com/2".to_owned()));
        install.goes_live().await;

        done(undo(cx, admin, &event).await);
        let first = ("my-blog.apps.test".to_owned(), "https://my-blog.apps.test/2".to_owned());
        assert_eq!(now().await, first);
        let settings = TemplateSettings::of(&install.service().await).unwrap();
        assert!(settings.main_addresses.is_empty() && settings.own.is_empty());
        install.goes_live().await;

        // What a person typed under Env vars comes back too.
        install.set("HOST", "typed.example").await;
        let mut secret = ChangeEnvVar::new(install.var("HOST").await.id);
        secret.secret = Some(true);
        done(run(cx, admin, secret).await);
        done(install.update(&made.id).await);
        install.goes_live().await;
        let (_, event) = done(run(cx, admin, action("shop.com")).await);
        install.goes_live().await;
        done(undo(cx, admin, &event).await);
        assert_eq!(now().await.0, "typed.example");
        // It may be secret, so it stands in the env var and nowhere else.
        assert!(install.var("HOST").await.secret);
        let settings = TemplateSettings::of(&install.service().await).unwrap();
        assert!(settings.main_addresses.is_empty() && settings.own.contains("HOST"));
        let events = audit_events::Entity::find().all(cx.db.read()).await.unwrap();
        let text = format!("{events:?} {:?}", install.service().await);
        assert!(!text.contains("typed.example") && text.contains("typed under Env vars"));
        install.goes_live().await;
        done(run(cx, admin, action("my-blog.apps.test")).await);
        assert_eq!(now().await, first);
    })
    .await;
}

/// Podnest's own addresses lead to its own server only.
#[tokio::test]
async fn on_another_server_only_an_own_domain_is_the_main_address() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, admin) = (&install.cx, &install.team.admin);
        let tx = cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("two".into()),
            name: Set("Two".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("192.0.2.7".into())),
            roles: Set(Json(json!(["run", "build"]))),
            status: Set(ONLINE.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let there = || {
            let mut action = install.action();
            action.server_id = "two".into();
            action
        };
        let change = preview(cx, admin, there()).await.unwrap();
        assert_eq!(change.after["addresses"], json!([]));
        assert!(change.warnings.iter().any(|one| one.contains("another server")));
        let (made, _) = done(run(cx, admin, there()).await);
        install.goes_live().await;

        // This name may lead there with a DNS record of its own, but only as a domain.
        let mut action = ChangeTemplateAddress::new(&made.id, "my-blog.apps.test");
        action.apps_domain = Some("apps.test".into());
        let refused = error(run(cx, admin, action).await);
        assert!(refused.public_message().contains("Add this domain"), "{refused}");
    })
    .await;
}

#[tokio::test]
async fn a_plan_says_what_would_run() {
    both(|db| async move {
        let install = Install::new(db).await;
        let change = preview(&install.cx, &install.team.admin, install.action()).await.unwrap();
        assert_eq!(change.after["images"], json!({ "app": "blog:1" }));
        assert_eq!(change.after["addresses"], json!(["my-blog.apps.test"]));
        assert_eq!(change.after["variables"], json!(["MAIL"]));
        assert_eq!(change.warnings.len(), 1);
        assert!(!change.after.to_string().contains("me@example.com"));

        // An AI may only ask for it.
        let ai = Actor { kind: ActorKind::Mcp, ..install.team.key.clone() };
        let answer = run(&install.cx, &ai, install.action()).await.unwrap();
        assert!(matches!(answer, Outcome::Waiting { .. }));
        assert!(services::Entity::find().one(install.cx.db.read()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn an_install_can_bring_its_backup_plan() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, team) = (&install.cx, &install.team);
        let settings = [("url".into(), Some("https://nas.example.com/b".into()))];
        let place = |team_id: &str| {
            let settings = settings.clone().into_iter().collect();
            CreateStore::new(team_id.into(), StoreKind::Webdav, "NAS".into(), settings)
        };
        let store_id = done(run(cx, &team.admin, place(&team.id)).await).0.id;
        let other = Team::add(cx, "other").await;
        let foreign = done(run(cx, &other.owner, place(&other.id)).await).0.id;
        let with = |store_id: &str, change: fn(&mut InstallBackups)| {
            let mut backups = InstallBackups { store_id: store_id.into(), ..Default::default() };
            change(&mut backups);
            install.action().with_backups(backups)
        };

        // Without volumes there is nothing to copy, and nothing to warn about.
        assert!(!keeps_data(&blog("1", json!([]))) && keeps_data(&with_data("1")));
        let nothing = error(run(cx, &team.admin, with(&store_id, |_| ())).await);
        assert!(nothing.public_message().contains("keeps no data"), "{nothing}");
        install.list(&with_data("1")).await;

        let change = preview(cx, &team.admin, install.action()).await.unwrap();
        assert_eq!(change.after["backups"], Value::Null);
        let warns = |change: &Change, of: &str| change.warnings.iter().any(|one| one.contains(of));
        assert!(warns(&change, "no backups"), "{:?}", change.warnings);
        for (action, field) in [
            (with(&foreign, |_| ()), "store_id"),
            (with(&store_id, |new| new.schedule = Some("often".into())), "schedule"),
            (with(&store_id, |new| new.time_zone = Some("Mars".into())), "time_zone"),
            (with(&store_id, |new| new.keep_count = Some(-1)), "keep_count"),
            (with(&store_id, |new| new.by_time.weekly = -1), "keep_weekly"),
            (
                with(&store_id, |new| {
                    new.keep_count = Some(3);
                    new.by_time.daily = 7;
                }),
                "keep_count",
            ),
        ] {
            let Error::Invalid { field: found, .. } = error(run(cx, &team.admin, action).await)
            else {
                panic!("{field}")
            };
            assert_eq!(found, field);
        }
        // Nothing is left of an install that was refused.
        assert!(services::Entity::find().one(cx.db.read()).await.unwrap().is_none());

        let action = with(&store_id, |new| new.time_zone = Some("Asia/Kolkata".into()));
        let change = preview(cx, &team.admin, action).await.unwrap();
        assert_eq!(change.after["backups"]["schedule"], "0 3 * * *");
        assert!(warns(&change, "offline while its volumes are copied"));
        assert!(!warns(&change, "no backups"));

        let action = with(&store_id, |new| new.time_zone = Some("Asia/Kolkata".into()));
        let (made, event) = done(run(cx, &team.admin, action).await);
        let plan = backup_plans::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        assert_eq!((plan.service_id.as_ref(), &plan.store_id), (Some(&made.id), &store_id));
        assert_eq!((&*plan.schedule, &*plan.time_zone), ("0 3 * * *", "Asia/Kolkata"));
        assert_eq!((plan.keep_count, plan.keep_days, plan.part), (Some(7), None, None));
        assert!(plan.enabled);
        // It is a plan like any other, and goes to the bin and comes back with its service.
        done(undo(cx, &team.admin, &event).await);
        let back = RestoreTemplateService { id: made.id };
        done(run(cx, &team.admin, back).await);
        let change = ChangePlan {
            id: plan.id,
            edit: PlanEdit { enabled: Some(false), ..Default::default() },
        };
        done(run(cx, &team.admin, change).await);

        // The usual seven would delete what is kept by day, week and month.
        let by_time = ByTime { daily: 7, weekly: 4, monthly: 0 };
        let mut backups = InstallBackups { store_id, ..Default::default() };
        backups.by_time = by_time;
        let mut action = install.action().with_backups(backups);
        action.name = "Second".into();
        let (made, _) = done(run(cx, &team.admin, action).await);
        let plan = backup_plans::Entity::find().filter(backup_plans::Column::ServiceId.eq(made.id));
        let plan = plan.one(cx.db.read()).await.unwrap().unwrap();
        assert_eq!((plan.keep_count, plan.keep_days), (None, None));
        assert_eq!(ByTime::of(cx.db.read(), &plan.id).await.unwrap(), Some(by_time));
    })
    .await;
}

/// Some keep it in a folder beside the Compose file, which `engine` puts into a volume, too.
#[test]
fn a_folder_of_the_project_is_data_too() {
    let with = |mount: &str| {
        let mut template = blog("1", json!([]));
        template.compose = template.compose.replace("./files/app.conf:/app.conf", mount);
        keeps_data(&template)
    };
    assert!(with("./files/world:/data"));
    assert!(!with("./files/world:/data:ro"));
    assert!(!with("./files/app.conf:/app.conf"));

    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/catalog");
    for (slug, keeps) in
        [("minecraft", true), ("pastefy", true), ("ghost", true), ("adminer", false)]
    {
        let read = |file: &str| std::fs::read_to_string(folder.join(slug).join(file)).unwrap();
        let mut template: Value = serde_json::from_str(&read("template.json")).unwrap();
        template["compose"] = read("compose.yaml").into();
        assert_eq!(keeps_data(&Definition::read(&template.to_string()).unwrap()), keeps, "{slug}");
    }
}

/// Env vars and backups have permissions of their own, so an install is no way around them.
#[tokio::test]
async fn what_an_install_brings_needs_its_own_right() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, team) = (&install.cx, &install.team);
        install.list(&with_data("1")).await;
        let settings = [("url".into(), Some("https://nas.example.com/b".into()))];
        let place = CreateStore::new(
            team.id.clone(),
            StoreKind::Webdav,
            "NAS".into(),
            settings.into_iter().collect(),
        );
        let store_id = done(run(cx, &team.admin, place).await).0.id;
        let backups = || InstallBackups { store_id: store_id.clone(), ..Default::default() };
        let (create, env, plan) = ("services.create", "env_vars.create", "backups.create");
        for (number, (permissions, backed_up, missing)) in [
            (vec!["services.*"], false, Some(env)),
            (vec!["services.*", env], false, None),
            (vec!["services.*", env], true, Some(plan)),
            (vec![create, env, plan], true, Some("services.restart")),
            (vec![create, env, plan, "services.restart"], true, None),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("key_{number}");
            let tx = cx.db.begin_write().await.unwrap();
            api_keys::Entity::insert(api_keys::ActiveModel {
                id: Set(id.clone()),
                team_id: Set(team.id.clone()),
                user_id: Set(Some(team.owner.id.clone())),
                name: Set(id.clone()),
                token_hash: Set(id.clone()),
                permissions: Set(Json(json!(permissions))),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let key = Actor { kind: ActorKind::ApiKey, id, ip: None };
            let action = install.action();
            let action = if backed_up { action.with_backups(backups()) } else { action };
            let answer = run(cx, &key, action).await.map(drop);
            match (answer, missing) {
                (Ok(()), None) => {}
                (Err(error), Some(missing)) => {
                    assert!(error.public_message().contains(missing), "{missing}: {error}");
                }
                other => panic!("{permissions:?} {other:?}"),
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_wrong_install_makes_nothing() {
    both(|db| async move {
        let install = Install::new(db).await;
        let with = |code, change: fn(&mut InstallTemplate)| {
            let mut action = install.action();
            change(&mut action);
            (action, code)
        };
        let wrong = [
            with("invalid", |action| action.variables.clear()),
            with("invalid", |action| drop(action.variables.insert("KEY".into(), "mine".into()))),
            with("not_found", |action| action.template = "nothing".into()),
            with("conflict", |action| action.apps_domain = None),
            with("not_found", |action| action.server_id = "srv_x".into()),
        ];
        for (action, code) in wrong {
            let result = run(&install.cx, &install.team.owner, action).await;
            assert_eq!(error(result).code(), code);
        }
        let other = Team::add(&install.cx, "other").await;
        let result = run(&install.cx, &other.owner, install.action()).await;
        assert_eq!(error(result).code(), "not_found");
        assert!(services::Entity::find().one(install.cx.db.read()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn an_update_keeps_what_people_and_podnest_chose() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        let first = install.env().await;
        let busy = error(install.update(&id).await);
        assert!(busy.public_message().contains("still being"), "{busy}");
        install.goes_live().await;
        let same = error(install.update(&id).await);
        assert_eq!(same.public_message(), "It already has the newest version.");

        install.set("HOST", "blog.example.com").await;
        let scope = podnest_db::kinds::ScopeType::Service;
        let extra = CreateEnvVar::new(scope, &id, "EXTRA", "mine".into());
        run(&install.cx, &install.team.admin, extra).await.unwrap();
        install.list(&blog("2", json!([{ "name": "SALT", "make": "password" }]))).await;
        done(install.update(&id).await);

        let second = install.env().await;
        for name in ["KEY", "MAIL"] {
            assert_eq!(second[name], first[name], "{name}");
        }
        assert_eq!(second["URL"].expose(), "https://blog.example.com/2");
        assert_eq!(second["EXTRA"].expose(), "mine");
        assert_eq!(second["SALT"].expose().len(), 32);
        assert_eq!(install.jobs().await.last().unwrap()["version"], "2");
        // The list of env vars shows what the new version gets.
        let url = install.var("URL").await;
        assert_eq!(open(&install.cx, &url).unwrap().unwrap(), second["URL"]);
        // The old version is still the one that runs.
        assert_eq!(install.service().await.version.as_deref(), Some("1"));

        install.goes_live().await;
        install.list(&blog("3", json!([]))).await;
        done(install.update(&id).await);
        let third = install.env().await;
        assert_eq!(third["URL"].expose(), "https://blog.example.com/3");
        assert_eq!(third["EXTRA"].expose(), "mine");
        assert!(!third.contains_key("SALT"));
        assert!(install.vars().await.iter().all(|row| row.name != "SALT"));
    })
    .await;
}

#[tokio::test]
async fn an_update_that_did_not_work_can_be_tried_again() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        install.goes_live().await;
        let live = install.service().await;
        install.list(&blog("2", json!([]))).await;
        done(install.update(&id).await);
        install.goes_live().await;
        // `engine` went back to the first version.
        let tx = install.cx.db.begin_write().await.unwrap();
        live.clone().into_active_model().reset_all().update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        done(install.update(&id).await);
        // What the first try wrote is not taken for a wish of a person.
        assert_eq!(install.service().await.settings, live.settings);
    })
    .await;
}

/// The old version would meet data that the new one has already changed.
#[tokio::test]
async fn going_back_to_an_old_version_is_refused() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        install.goes_live().await;
        let old = install.service().await.live_deploy_id.unwrap();
        install.list(&blog("2", json!([]))).await;
        done(install.update(&id).await);
        install.goes_live().await;
        let back = Rollback { deploy_id: old };
        let message = error(run(&install.cx, &install.team.admin, back).await).public_message();
        assert!(message.contains("Restore a backup"), "{message}");
    })
    .await;
}

#[tokio::test]
async fn an_update_asks_for_new_information() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        install.goes_live().await;
        let asks = json!([{ "name": "LICENSE", "make": "input", "required": true }]);
        install.list(&blog("2", asks)).await;
        let message = error(install.update(&id).await).public_message();
        assert!(message.ends_with("add these env vars first: LICENSE."), "{message}");
        let scope = podnest_db::kinds::ScopeType::Service;
        let new = CreateEnvVar::new(scope, &id, "LICENSE", "abc".into());
        run(&install.cx, &install.team.admin, new).await.unwrap();
        done(install.update(&id).await);
        assert_eq!(install.env().await["LICENSE"].expose(), "abc");

        let tx = install.cx.db.begin_write().await.unwrap();
        templates::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        install.goes_live().await;
        let message = error(install.update(&id).await).public_message();
        assert!(message.contains("no longer in Podnest's list"), "{message}");
    })
    .await;
}

#[tokio::test]
async fn a_service_is_renamed_deleted_and_restored() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        let rename = RenameTemplateService { id: id.clone(), name: " News ".into() };
        let (_, event) = done(run(&install.cx, &install.team.admin, rename).await);
        assert_eq!(
            (&*install.service().await.name, &*install.service().await.slug),
            ("News", "my-blog")
        );
        done(undo(&install.cx, &install.team.admin, &event).await);
        assert_eq!(install.service().await.name, "My Blog");

        let delete = DeleteTemplateService { id: id.clone() };
        let (_, event) = done(run(&install.cx, &install.team.admin, delete).await);
        assert!(install.service().await.deleted_at.is_some());
        assert_eq!(error(install.update(&id).await).code(), "not_found");
        done(undo(&install.cx, &install.team.admin, &event).await);
        assert!(install.service().await.deleted_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_service_counts_in_the_limits_with_its_whole_file() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, team) = (&install.cx, &install.team);
        let id = install.installed().await.0.id;
        let settings = TemplateSettings::of(&install.service().await).unwrap();
        assert_eq!((settings.total_memory_mb, settings.total_cpu_milli), (Some(1024), None));

        let one = Amounts { services_max: Some(1), ..Amounts::default() };
        let limit = CreateLimit::new(ScopeType::Environment, &install.environment, one);
        let limit = done(run(cx, &team.owner, limit).await).0.id;
        let refused = error(run(cx, &team.admin, install.action()).await);
        assert!(refused.public_message().contains("1 services"), "{refused}");
        assert_eq!(services::Entity::find().all(cx.db.read()).await.unwrap().len(), 1);

        // One in the bin does not count, and cannot come back into a full environment.
        done(run(cx, &team.admin, DeleteTemplateService { id: id.clone() }).await);
        let none = NewAmounts { services_max: Some(Some(0)), ..Default::default() };
        done(run(cx, &team.owner, ChangeLimit { id: limit.clone(), amounts: none }).await);
        let back = || run(cx, &team.admin, RestoreTemplateService { id: id.clone() });
        assert_eq!(error(back().await).code(), "conflict");
        let one = NewAmounts { services_max: Some(Some(1)), ..Default::default() };
        done(run(cx, &team.owner, ChangeLimit { id: limit, amounts: one }).await);
        done(back().await);
    })
    .await;
}

/// Its env vars can name other images, so whoever chooses a login can read all that it can read.
#[tokio::test]
async fn private_images_need_the_right_to_use_their_connection() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, team) = (&install.cx, &install.team);
        let connect = async |team: &Team, kind, provider: &str, fields: &[(&str, &str)]| {
            let fields =
                fields.iter().map(|(id, value)| ((*id).to_owned(), Some(Secret::from(*value))));
            let (provider, name) = (provider.to_owned(), provider.to_owned());
            let id = team.id.clone();
            let new = CreateConnection::new(id, kind, provider, name, fields.collect());
            done(run(cx, &team.owner, new).await).0.id
        };
        let login = [("username", "dana"), ("password", "hunter2")];
        let hub = connect(team, ConnectionKind::Registry, "docker_hub", &login).await;
        let github = connect(team, ConnectionKind::Registry, "github", &login).await;
        let ai = connect(team, ConnectionKind::Ai, "mistral", &[("api_key", "x")]).await;
        let other = Team::add(cx, "other").await;
        let foreign = connect(&other, ConnectionKind::Registry, "docker_hub", &login).await;
        let list = |ids: &[&String]| ids.iter().map(|id| (*id).clone()).collect::<Vec<_>>();
        let with = |ids: &[&String]| {
            let mut action = install.action();
            action.registries = list(ids);
            action
        };

        assert_eq!(error(preview(cx, &team.owner, with(&[&foreign])).await).code(), "not_found");
        for wrong in [vec![&ai], vec![&hub, &hub]] {
            let error = error(preview(cx, &team.owner, with(&wrong)).await);
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "registries"));
        }
        let read = |id: &String| ("connections.read".to_owned(), Some(id.clone()));
        let needs = async |action: ChangeTemplateRegistries| {
            let tx = cx.db.begin_write().await.unwrap();
            let needs = action.needs(&tx).await.unwrap();
            needs.into_iter().map(|(name, target)| (name, target.id)).collect::<Vec<_>>()
        };
        {
            let tx = cx.db.begin_write().await.unwrap();
            let needs = with(&[&hub]).needs(&tx).await.unwrap();
            assert!(
                needs.iter().any(|(name, target)| (name.clone(), target.id.clone()) == read(&hub))
            );
        }
        let plan = preview(cx, &team.owner, with(&[&hub])).await.unwrap();
        assert_eq!(plan.after["registries"], json!([hub]));
        let id = done(run(cx, &team.owner, with(&[&hub])).await).0.id;
        let versions = async || {
            let rows = deploys::Entity::find().order_by_asc(deploys::Column::Number);
            let rows = rows.all(cx.db.read()).await.unwrap();
            rows.iter()
                .map(|row| StackSettings::read(&row.settings.0).unwrap().registries)
                .collect::<Vec<_>>()
        };
        let now = async || TemplateSettings::of(&install.service().await).unwrap().registries;
        assert_eq!((now().await, versions().await), (list(&[&hub]), vec![list(&[&hub])]));
        let change =
            |ids: &[&String]| ChangeTemplateRegistries { id: id.clone(), registries: list(ids) };
        let busy = error(preview(cx, &team.owner, change(&[])).await);
        assert!(busy.public_message().contains("still being"), "{busy}");
        install.goes_live().await;
        assert_eq!(error(preview(cx, &team.owner, change(&[&foreign])).await).code(), "not_found");
        assert_eq!(error(preview(cx, &team.owner, change(&[&ai])).await).code(), "invalid");
        assert_eq!(needs(change(&[])).await, []);
        assert_eq!(needs(change(&[&hub])).await, []);
        assert_eq!(needs(change(&[&hub, &github])).await, [read(&github)]);
        done(run(cx, &team.owner, change(&[&hub, &github])).await);
        assert_eq!(now().await, list(&[&hub, &github]));

        // A version that runs has the old list, so the same version can start again with the new.
        done(install.update(&id).await);
        assert_eq!(versions().await[1], list(&[&hub, &github]));
        install.goes_live().await;
        let same = error(install.update(&id).await);
        assert_eq!(same.public_message(), "It already has the newest version.");

        // Without it, the service could not get its images again.
        let delete = |id: &String| DeleteConnection { id: id.clone() };
        assert_eq!(error(preview(cx, &team.owner, delete(&hub)).await).code(), "conflict");
        let event = done(run(cx, &team.owner, change(&[])).await).1;
        preview(cx, &team.owner, delete(&hub)).await.unwrap();
        // One that was taken away counts at once, so nothing has to start again.
        assert_eq!(error(install.update(&id).await).code(), "conflict");
        done(undo(cx, &team.owner, &event).await);
        assert_eq!(now().await, list(&[&hub, &github]));
    })
    .await;
}

#[tokio::test]
async fn the_memory_of_an_installed_service_can_be_raised() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, team) = (&install.cx, &install.team);
        let id = done(run(cx, &team.owner, install.action()).await).0.id;
        let change = |memory_mb| ChangeTemplateMemory { id: id.clone(), memory_mb };
        let newest = async || {
            let rows = deploys::Entity::find().order_by_desc(deploys::Column::Number);
            let row = rows.one(cx.db.read()).await.unwrap().unwrap();
            StackSettings::read(&row.settings.0).unwrap().memory_mb
        };
        let busy = error(preview(cx, &team.owner, change(Some(4096))).await);
        assert!(busy.public_message().contains("still being"), "{busy}");
        install.goes_live().await;
        for wrong in [0, 15, u64::MAX] {
            let error = error(preview(cx, &team.owner, change(Some(wrong))).await);
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "memory_mb"));
        }
        assert_eq!(newest().await, 1024);
        let event = done(run(cx, &team.owner, change(Some(4096))).await).1;
        // The same version starts again with it, and keeps it from then on.
        done(install.update(&id).await);
        assert_eq!(newest().await, 4096);
        install.goes_live().await;
        let same = error(install.update(&id).await);
        assert_eq!(same.public_message(), "It already has the newest version.");

        done(undo(cx, &team.owner, &event).await);
        assert_eq!(TemplateSettings::of(&install.service().await).unwrap().memory_mb, None);
        done(install.update(&id).await);
        assert_eq!(newest().await, 1024);
    })
    .await;
}

fn with_limit(version: &str, limit: &str) -> Definition {
    let mut blog = blog(version, json!([]));
    let limit = format!("    {limit}\n    environment:");
    blog.compose = blog.compose.replace("    environment:", &limit);
    blog
}

#[tokio::test]
async fn a_chosen_memory_wins_over_a_lower_limit_of_the_template() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        install.goes_live().await;
        let change = |memory_mb| ChangeTemplateMemory { id: id.clone(), memory_mb };
        done(run(&install.cx, &install.team.admin, change(Some(4096))).await);
        let total = async || install.service().await.settings.0["total_memory_mb"].clone();
        for (version, limit, expected) in [
            ("2", "mem_limit: 2g", 4096),
            ("3", "deploy: { resources: { limits: { memory: 2g, cpus: '0.5' } } }", 4096),
            // A higher one of the template stays.
            ("4", "mem_limit: 6g", 6144),
        ] {
            install.list(&with_limit(version, limit)).await;
            let plan = install.plan_of_update(&id).await;
            assert_eq!(plan.after["total_memory_mb"], expected, "{limit}");
            done(install.update(&id).await);
            install.goes_live().await;
            assert_eq!(total().await, expected, "{limit}");
            // Its env vars and files are still there.
            assert_eq!(install.env().await["MAIL"].expose(), "me@example.com");
        }
        // And it can still be raised.
        done(run(&install.cx, &install.team.admin, change(Some(8192))).await);
        done(install.update(&id).await);
        assert_eq!(total().await, 8192);
    })
    .await;
}

#[tokio::test]
async fn an_update_says_old_and_new_memory() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        install.goes_live().await;
        install.list(&blog("2", json!([]))).await;
        let plan = install.plan_of_update(&id).await;
        assert!(!plan.warnings.join(" ").contains("memory"), "{:?}", plan.warnings);

        let mut large = with_limit("2", "mem_limit: 7g");
        large.uses_mb = Some(1001);
        install.list(&large).await;
        let plan = install.plan_of_update(&id).await;
        let totals = (&plan.before["total_memory_mb"], &plan.after["total_memory_mb"]);
        assert_eq!(totals, (&json!(1024), &json!(7168)));
        assert_eq!(plan.after["too_little_memory"], true);
        let text = plan.warnings.join(" ");
        assert!(text.contains("up to 7168 MB of memory. Now it is 1024 MB."), "{text}");
        assert!(text.contains("less than that free"), "{text}");

        // A team at its limit hears it before anything stops.
        let amounts = Amounts { memory_mb: Some(1500), ..Default::default() };
        let limit = CreateLimit::new(ScopeType::Team, &install.team.id, amounts);
        done(run(&install.cx, &install.team.owner, limit).await);
        let refused = error(install.update(&id).await);
        assert!(refused.public_message().contains("1500 MB of memory"), "{refused}");
        assert_eq!(install.service().await.settings.0["total_memory_mb"], 1024);
    })
    .await;
}

#[tokio::test]
async fn a_memory_limit_in_an_env_var_counts_with_its_own_default() {
    both(|db| async move {
        let install = Install::new(db).await;
        let id = install.installed().await.0.id;
        install.goes_live().await;
        let optional = json!([{ "name": "SIZE", "make": "input" }]);
        let mut next = blog("2", optional);
        next.compose = with_limit("2", "mem_limit: ${SIZE:-3g}").compose;
        install.list(&next).await;
        assert_eq!(install.plan_of_update(&id).await.after["total_memory_mb"], 3072);

        // A lower number of a person takes nothing away from it.
        let change = ChangeTemplateMemory { id: id.clone(), memory_mb: Some(2048) };
        done(run(&install.cx, &install.team.admin, change).await);
        assert_eq!(install.plan_of_update(&id).await.after["total_memory_mb"], 3072);
        done(install.update(&id).await);
        install.goes_live().await;

        // What a person wrote into the env var is sealed, so the plan says no number.
        let size = CreateEnvVar::new(ScopeType::Service, &id, "SIZE", "5g".into());
        done(run(&install.cx, &install.team.admin, size).await);
        next.version = "3".to_owned();
        install.list(&next).await;
        let plan = install.plan_of_update(&id).await;
        assert_eq!(plan.after["total_memory_mb"], Value::Null);
        assert!(!plan.warnings.join(" ").contains("memory"), "{:?}", plan.warnings);
        done(install.update(&id).await);
        assert_eq!(install.service().await.settings.0["total_memory_mb"], 5120);
    })
    .await;
}

#[test]
fn a_chosen_memory_never_lowers_a_limit_in_an_env_var() {
    let text = "services:\n  app:\n    image: blog\n    mem_limit: ${SIZE:-3g}\n";
    for (set, chosen, stays) in [
        (None, 2048, true),
        (None, 4096, false),
        (Some("5g"), 4096, true),
        (Some("1g"), 2048, false),
    ] {
        let mut stack = Stack::new(text);
        stack.env.extend(set.map(|size: &str| ("SIZE".to_owned(), Secret::from(size))));
        give_at_least(&mut stack, chosen).unwrap();
        assert_eq!(stack.compose.expose() == text, stays, "{set:?} {chosen}");
        if !stays {
            let project = Project::read(stack.compose.expose(), &|_| None).unwrap();
            assert_eq!(project.services["app"].memory_mb, Some(chosen));
        }
    }
}

/// Each template of the list whose limits are plain numbers or have a default.
#[test]
fn the_plan_counts_the_memory_of_every_template_right() {
    let list = concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates/catalog");
    let mut counted = 0;
    for folder in std::fs::read_dir(list).unwrap() {
        let folder = folder.unwrap().path();
        let read = |name: &str| std::fs::read_to_string(folder.join(name));
        let (Ok(compose), Ok(json)) = (read("compose.yaml"), read("template.json")) else {
            continue;
        };
        let mut json: Value = serde_json::from_str(&json).unwrap();
        json["compose"] = json!(compose);
        let Ok(template) = Definition::read(&json.to_string()) else { continue };
        let value = |name: &str| {
            let variable = template.variables.iter().find(|v| v.name == name)?;
            variable.value.clone()
        };
        let Ok(project) = Project::read(&compose, &value) else { continue };
        let open_ports = template.needs.iter().any(|need| need == "ports");
        let (copies, _) = project.copies(open_ports, &BTreeSet::new());
        let real = project.totals(template.memory_mb.unwrap_or(1024), false, &copies).0;
        let said = total_of_next(&template, &BTreeSet::new(), None);
        assert_eq!(said, Some(real), "{folder:?}");
        counted += 1;
    }
    assert!(counted > 700, "{counted}");
}

/// A template can say that it needs the server's own network. That gives it nothing.
#[tokio::test]
async fn a_template_cannot_take_the_servers_own_network() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, team) = (&install.cx, &install.team);
        let mut wants = blog("1", json!([]));
        wants.needs = vec!["host_network".into(), "ports".into()];
        wants.compose = wants.compose.replace("    ports:", "    network_mode: host\n    ports:");
        install.list(&wants).await;
        let refused = run(cx, &team.owner, install.action()).await.map(drop).unwrap_err();
        assert!(refused.public_message().contains("network_mode"), "{refused}");
        assert_eq!(services::Entity::find().all(cx.db.read()).await.unwrap(), []);

        // Nor can the next version of one that is installed.
        install.list(&blog("1", json!([]))).await;
        let id = install.installed().await.0.id;
        install.goes_live().await;
        wants.version = "2".into();
        install.list(&wants).await;
        let refused = install.update(&id).await.map(drop).unwrap_err();
        assert!(refused.public_message().contains("network_mode"), "{refused}");
        assert!(!crate::areas::host_network::may_be_there(cx.db.read(), &id).await.unwrap());
    })
    .await;
}

/// The list of Podnest has a few that ask for it. Each is refused.
#[test]
fn no_template_of_the_list_gets_the_servers_own_network() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/catalog");
    let mut count = 0;
    for one in std::fs::read_dir(folder).unwrap().flatten() {
        let text = std::fs::read_to_string(one.path().join("compose.yaml")).unwrap();
        if text.contains("network_mode: host") {
            count += 1;
            let read = Project::read(&text, &|_| Some("1".into()));
            assert!(read.is_err(), "{}", one.path().display());
        }
    }
    assert!(count > 0, "none was found, so this shows nothing");
}
