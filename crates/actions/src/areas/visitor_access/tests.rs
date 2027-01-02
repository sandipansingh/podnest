use podnest_core::Secret;
use podnest_db::{
    entities::jobs,
    sea_orm::{ActiveModelTrait, prelude::Expr},
    testing::both,
};

use super::*;
use crate::{
    Actor, Outcome,
    areas::{
        copies::{ChangeEnvironment, DuplicateEnvironment, DuplicateProject, DuplicateService},
        environments::CreateEnvironment,
        gate::{SetLoginGate, all_on, is_on, is_own_on},
        projects::CreateProject,
        services::CreateService,
        site_rules::{ChangeSiteRules, login_of, with_password},
    },
    preview, run,
    testing::Team,
    undo,
};

struct Shop {
    cx: Cx,
    team: Team,
    project: String,
    production: String,
    staging: String,
    live: String,
    test: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = act(&cx, &team.owner, CreateProject::new(&team.id, "shop")).await.0.id;
        let production = environments_of(&cx, &project).await.remove(0);
        let new = CreateEnvironment::new(&project, "staging");
        let staging = act(&cx, &team.owner, new).await.0.id;
        let live = app(&cx, &team.owner, &production, "live").await;
        let test = app(&cx, &team.owner, &staging, "test").await;
        Self { cx, team, project, production, staging, live, test }
    }

    async fn act<A: Action>(&self, action: A) -> (A::Output, String) {
        act(&self.cx, &self.team.owner, action).await
    }

    fn of_staging(&self, access: Option<Access>) -> SetVisitorAccess {
        SetVisitorAccess { scope: Scope::Environment(self.staging.clone()), access }
    }

    fn of_project(&self, access: Option<Access>) -> SetVisitorAccess {
        SetVisitorAccess { scope: Scope::Project(self.project.clone()), access }
    }

    async fn signs_in(&self, service: &str) -> bool {
        let db = self.cx.db.read();
        let on = is_on(db, service).await.unwrap();
        assert_eq!(all_on(db).await.unwrap().contains(service), on);
        on
    }

    /// The name that visitors need, which Caddy is told too.
    async fn name(&self, service: &str) -> Option<String> {
        let db = self.cx.db.read();
        let name = login_of(db, service).await.unwrap().map(|login| login.username);
        let rules = site_rules::all(&self.cx).await.unwrap().remove(service);
        assert_eq!(rules.and_then(|rules| rules.login).map(|login| login.username), name);
        assert_eq!(with_password(db).await.unwrap().contains(service), name.is_some());
        name
    }
}

async fn act<A: Action>(cx: &Cx, actor: &Actor, action: A) -> (A::Output, String) {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn app(cx: &Cx, owner: &Actor, environment: &str, name: &str) -> String {
    act(cx, owner, CreateService::new(environment, ServiceKind::App, name)).await.0.id
}

async fn environments_of(cx: &Cx, project: &str) -> Vec<String> {
    let rows = environments::Entity::find().filter(environments::Column::ProjectId.eq(project));
    rows.all(cx.db.read()).await.unwrap().into_iter().map(|row| row.id).collect()
}

fn password(name: &str) -> Option<Access> {
    let login = Login::new(name, &Secret::from("correct horse")).unwrap();
    Some(Access::Password { login })
}

#[tokio::test]
async fn an_environment_closes_its_apps_and_new_ones_too() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        assert!(!shop.signs_in(&shop.test).await);
        let (_, event) = shop.act(shop.of_staging(Some(Access::SignIn))).await;
        assert!(shop.signs_in(&shop.test).await);
        assert!(!shop.signs_in(&shop.live).await, "production stays open");
        let new = app(&shop.cx, &shop.team.owner, &shop.staging, "new").await;
        assert!(shop.signs_in(&new).await);
        // It is not its own choice, so its own switch stays off.
        assert!(!is_own_on(shop.cx.db.read(), &new).await.unwrap());

        shop.act(shop.of_staging(password("guest"))).await;
        assert!(!shop.signs_in(&shop.test).await);
        assert_eq!(shop.name(&shop.test).await.as_deref(), Some("guest"));
        assert_eq!(shop.name(&shop.live).await, None);
        // The history knows neither the password nor its hash.
        let said = preview(&shop.cx, &shop.team.owner, shop.of_staging(None)).await.unwrap();
        assert!(!said.before.to_string().contains("$2"), "{}", said.before);
        assert!(said.warnings[0].contains("Everyone"), "{:?}", said.warnings);

        // Undo of the older change would bring back something else by now.
        assert!(undo(&shop.cx, &shop.team.owner, &event).await.is_err());
        let (_, event) = shop.act(shop.of_staging(None)).await;
        assert_eq!(shop.name(&shop.test).await, None);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.name(&shop.test).await.as_deref(), Some("guest"));
    })
    .await;
}

#[tokio::test]
async fn an_environment_wins_over_its_project_and_an_app_keeps_its_own() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(shop.of_project(password("team"))).await;
        for app in [&shop.live, &shop.test] {
            assert_eq!(shop.name(app).await.as_deref(), Some("team"));
        }
        shop.act(shop.of_staging(Some(Access::Open))).await;
        assert_eq!(shop.name(&shop.test).await, None);
        shop.act(shop.of_staging(Some(Access::SignIn))).await;
        assert_eq!(shop.name(&shop.test).await, None);
        assert!(shop.signs_in(&shop.test).await);

        let mut own = ChangeSiteRules::new(&shop.live);
        own.login = Some(Some(Login::new("own", &Secret::from("another horse")).unwrap()));
        shop.act(own).await;
        assert_eq!(shop.name(&shop.live).await.as_deref(), Some("own"));
        let mut without = ChangeSiteRules::new(&shop.live);
        without.login = Some(None);
        let said = preview(&shop.cx, &shop.team.owner, without).await.unwrap().warnings;
        assert!(said[0].contains("environment or project"), "{said:?}");

        // Its own gate stays on when the shared one goes.
        let on = SetLoginGate { service_id: shop.test.clone(), on: true };
        shop.act(on).await;
        shop.act(shop.of_staging(Some(Access::Open))).await;
        assert!(shop.signs_in(&shop.test).await);

        // A project that is open is one without a choice.
        shop.act(shop.of_project(Some(Access::Open))).await;
        assert_eq!(chosen(shop.cx.db.read(), &shop.project).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn a_preview_follows_the_environment_of_its_app() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let new = CreateEnvironment::new(&shop.project, "pull request 1");
        let environment = shop.act(new).await.0.id;
        let copy = app(&shop.cx, &shop.team.owner, &environment, "copy").await;
        let tx = db.begin_write().await.unwrap();
        let kind = environments::ActiveModel {
            id: Set(environment.clone()),
            kind: Set(EnvironmentKind::Preview),
            ..Default::default()
        };
        kind.update(&*tx).await.unwrap();
        previews::Entity::insert(previews::ActiveModel {
            id: Set(new_id("prv")),
            service_id: Set(shop.test.clone()),
            environment_id: Set(environment.clone()),
            pull_request: Set(1),
            branch: Set("change".into()),
            closed_at: Set(None),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        shop.act(shop.of_staging(Some(Access::SignIn))).await;
        assert!(shop.signs_in(&copy).await);
        // Its routes change too.
        let told = jobs::Entity::find().all(db.read()).await.unwrap();
        assert!(told.iter().any(|job| {
            job.payload.0["handler"] == gate::APPLY && job.payload.0["service_id"] == *copy
        }));
        shop.act(shop.of_staging(None)).await;
        shop.act(SetVisitorAccess {
            scope: Scope::Environment(shop.production.clone()),
            access: Some(Access::SignIn),
        })
        .await;
        assert!(!shop.signs_in(&copy).await);

        // A choice for the preview itself would do nothing, so nobody may think that it is closed.
        let scope = Scope::Environment(environment);
        let own = SetVisitorAccess { scope, access: Some(Access::SignIn) };
        let error = run(&shop.cx, &shop.team.owner, own).await.map(|_| ()).unwrap_err();
        assert!(error.public_message().contains("environment of its app"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_copy_stays_closed_and_a_move_says_what_it_opens() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(shop.of_staging(password("guest"))).await;
        let in_environment = async |id: &str| {
            let rows = services::Entity::find().filter(services::Column::EnvironmentId.eq(id));
            rows.one(shop.cx.db.read()).await.unwrap().unwrap().id
        };
        let environment = shop.act(DuplicateEnvironment::new(&shop.staging, "two")).await.0.id;
        let copy = in_environment(&environment).await;
        assert_eq!(shop.name(&copy).await.as_deref(), Some("guest"));
        // The whole environment has it, so the app needs none of its own.
        assert_eq!(site_rules::read(shop.cx.db.read(), &copy).await.unwrap().login, None);

        let project = shop.act(DuplicateProject::new(&shop.project, "other")).await.0.id;
        let mut closed = 0;
        for environment in environments_of(&shop.cx, &project).await {
            closed += usize::from(shop.name(&in_environment(&environment).await).await.is_some());
        }
        assert_eq!(closed, 2, "staging and its copy");

        let mut single = DuplicateService::new(&shop.test, "single");
        single.environment_id = Some(shop.production.clone());
        let single = shop.act(single).await.0.id;
        assert_eq!(shop.name(&single).await.as_deref(), Some("guest"));

        let away = ChangeEnvironment {
            service_id: shop.test.clone(),
            environment_id: shop.production.clone(),
        };
        let said = preview(&shop.cx, &shop.team.owner, away).await.unwrap().warnings;
        assert!(said[0].contains("should stay closed"), "{said:?}");
    })
    .await;
}

#[tokio::test]
async fn only_people_who_may_change_the_apps_choose_and_damage_closes() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let other = Team::add(&shop.cx, "other").await;
        assert!(run(&shop.cx, &other.owner, shop.of_staging(Some(Access::SignIn))).await.is_err());
        let login = Login { username: "a".into(), hash: Secret::from("no hash") };
        let odd = shop.of_staging(Some(Access::Password { login }));
        assert!(run(&shop.cx, &shop.team.owner, odd).await.is_err());

        shop.act(shop.of_staging(password("guest"))).await;
        for (column, value) in [("value_sealed", json!(null)), ("value", json!({ "a": 1 }))] {
            let tx = db.begin_write().await.unwrap();
            let row = settings::Entity::find()
                .filter(settings::Column::Key.eq(key(&shop.staging)))
                .one(&*tx)
                .await
                .unwrap()
                .unwrap();
            let mut change = settings::ActiveModel { id: Set(row.id), ..Default::default() };
            if column == "value" {
                change.value = Set(Some(Json(value)));
            } else {
                change.value_sealed = Set(None);
            }
            change.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let rules = site_rules::all(&shop.cx).await.unwrap().remove(&shop.test);
            let closed = rules == Some(site_rules::Rules::closed());
            assert!(closed || shop.signs_in(&shop.test).await, "{column}");
        }
        // A person can repair it.
        shop.act(shop.of_staging(password("guest"))).await;
        assert_eq!(shop.name(&shop.test).await.as_deref(), Some("guest"));
    })
    .await;
}

/// The settings of a Compose project can be megabytes, and every new set of routes asks this.
#[tokio::test]
async fn the_settings_of_other_services_are_not_read() {
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        shop.act(shop.of_staging(password("guest"))).await;
        let other = app(&shop.cx, &shop.team.owner, &shop.staging, "other").await;
        // Whoever reads the whole row fails.
        let tx = db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::Settings, Expr::value("no json"))
            .filter(services::Column::Id.eq(&other))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        services::Entity::find_by_id(&other).one(db.read()).await.unwrap_err();

        assert_eq!(shop.name(&shop.test).await.as_deref(), Some("guest"));
        assert_eq!(shop.name(&other).await.as_deref(), Some("guest"));
        let mut single = DuplicateService::new(&shop.test, "single");
        single.environment_id = Some(shop.production.clone());
        let single = shop.act(single).await.0.id;
        assert_eq!(shop.name(&single).await.as_deref(), Some("guest"));
        shop.act(shop.of_staging(Some(Access::SignIn))).await;
        assert!(shop.signs_in(&other).await);
    })
    .await;
}
