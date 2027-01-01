use podnest_db::{entities::jobs, sea_orm::ActiveModelTrait, testing::both};

use super::*;
use crate::{
    Actor, Outcome,
    areas::{
        domains::{CreateDomain, SwitchDomain},
        environments::CreateEnvironment,
        projects::CreateProject,
        services::CreateService,
    },
    run,
    testing::Team,
    undo,
};

async fn act<A: Action>(cx: &Cx, actor: &Actor, action: A) -> (A::Output, String) {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// A project, its first environment and an app in it.
async fn project(cx: &Cx, owner: &Actor, team: &str, name: &str) -> (String, String, String) {
    let project = act(cx, owner, CreateProject::new(team, name)).await.0.id;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&*project))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap()
        .id;
    let app = app(cx, owner, &environment, name).await;
    (project, environment, app)
}

async fn app(cx: &Cx, owner: &Actor, environment: &str, name: &str) -> String {
    act(cx, owner, CreateService::new(environment, ServiceKind::App, name)).await.0.id
}

async fn set_status(cx: &Cx, id: &str, status: &str) {
    let tx = cx.db.begin_write().await.unwrap();
    let row = domains::ActiveModel {
        id: Set(id.to_owned()),
        status: Set(status.to_owned()),
        ..Default::default()
    };
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// A domain that leads here and is proven.
async fn domain(cx: &Cx, owner: &Actor, app: &str, host: &str) -> String {
    let id = act(cx, owner, CreateDomain::new(app, host)).await.0.id;
    set_status(cx, &id, ACTIVE).await;
    id
}

async fn address(cx: &Cx, app: &str) -> Option<String> {
    let service = services::Entity::find_by_id(app).one(cx.db.read()).await.unwrap().unwrap();
    Bases::load(cx.db.read()).await.unwrap().address(&service)
}

fn set(scope: Scope, domain: Option<&str>) -> SetBaseDomain {
    SetBaseDomain { scope, domain_id: domain.map(str::to_owned) }
}

#[tokio::test]
async fn apps_of_the_environment_get_a_name_below_it_and_others_do_not() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (prj, production, web) = project(&cx, &team.owner, &team.id, "web").await;
        let dev = act(&cx, &team.owner, CreateEnvironment::new(&prj, "dev")).await.0.id;
        let (one, two) =
            (app(&cx, &team.owner, &dev, "one").await, app(&cx, &team.owner, &dev, "two").await);
        let star = domain(&cx, &team.owner, &web, "*.dev.shop.com").await;
        let environment = || Scope::Environment(dev.clone());

        let (_, event) = act(&cx, &team.admin, set(environment(), Some(&star))).await;
        assert_eq!(address(&cx, &one).await.as_deref(), Some("one.dev.shop.com"));
        assert_eq!(address(&cx, &two).await.as_deref(), Some("two.dev.shop.com"));
        assert_eq!(address(&cx, &web).await, None, "it is in another environment");
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        let wanted = json!({ "handler": "routes.apply", "service_id": web });
        assert!(jobs.iter().any(|job| job.payload.0 == wanted));

        // The project's holds for all that have none of their own.
        let other = domain(&cx, &team.owner, &web, "*.shop.com").await;
        act(&cx, &team.admin, set(Scope::Project(prj.clone()), Some(&other))).await;
        assert_eq!(address(&cx, &web).await.as_deref(), Some("web.shop.com"));
        assert_eq!(address(&cx, &one).await.as_deref(), Some("one.dev.shop.com"));
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(address(&cx, &one).await.as_deref(), Some("one.shop.com"));
        act(&cx, &team.admin, set(Scope::Project(prj), None)).await;
        assert_eq!(address(&cx, &web).await, None);
        act(&cx, &team.admin, set(Scope::Environment(production), Some(&star))).await;
        assert_eq!(address(&cx, &web).await.as_deref(), Some("web.dev.shop.com"));

        // The code of a stranger shares no domain with the team's sites.
        let tx = cx.db.begin_write().await.unwrap();
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(format!("preview_fork:{one}")),
            value: Set(Some(Json(json!("c0ffee")))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        act(&cx, &team.admin, set(environment(), Some(&star))).await;
        assert_eq!(address(&cx, &one).await, None);
        assert_eq!(address(&cx, &two).await.as_deref(), Some("two.dev.shop.com"));

        // Switched off, it gives no names. Switched on again, it does.
        for is_off in [true, false] {
            act(&cx, &team.admin, SwitchDomain { id: star.clone(), is_off }).await;
            assert_eq!(address(&cx, &two).await.is_none(), is_off);
        }

        // Somebody else proved the name since, or it leads to another place.
        set_status(&cx, &star, "waiting").await;
        assert_eq!(address(&cx, &web).await, None);
    })
    .await;
}

#[tokio::test]
async fn only_an_active_star_of_the_same_team_can_be_chosen() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (prj, _, web) = project(&cx, &team.owner, &team.id, "web").await;
        let other = Team::add(&cx, "other").await;
        let (theirs, _, app) = project(&cx, &other.owner, &other.id, "theirs").await;
        let foreign = domain(&cx, &other.owner, &app, "*.theirs.com").await;
        let plain = domain(&cx, &team.owner, &web, "www.shop.com").await;
        let waiting = act(&cx, &team.owner, CreateDomain::new(&web, "*.later.com")).await.0.id;
        let scope = || Scope::Project(prj.clone());
        for id in [&foreign, &plain, &waiting] {
            assert!(run(&cx, &team.owner, set(scope(), Some(id))).await.is_err());
        }
        let star = domain(&cx, &team.owner, &web, "*.shop.com").await;
        assert!(run(&cx, &team.member, set(scope(), Some(&star))).await.is_err());
        let to_theirs = set(Scope::Project(theirs.clone()), Some(&star));
        assert!(run(&cx, &other.owner, to_theirs).await.is_err());
        act(&cx, &team.owner, set(scope(), Some(&star))).await;
        let row = domains::Entity::find_by_id(&star).one(cx.db.read()).await.unwrap().unwrap();
        let warning = warning(cx.db.read(), &row).await.unwrap().unwrap();
        assert!(warning.contains("below"), "{warning}");
        let hosts: Vec<_> = choices(cx.db.read(), &team.id).await.unwrap();
        assert_eq!(hosts.iter().map(|base| &*base.host).collect::<Vec<_>>(), ["shop.com"]);

        // A project that went to another team leaves the names behind.
        let (docs, _, page) = project(&cx, &team.owner, &team.id, "docs").await;
        act(&cx, &team.owner, set(Scope::Project(docs.clone()), Some(&star))).await;
        assert_eq!(address(&cx, &page).await.as_deref(), Some("docs.shop.com"));
        let tx = cx.db.begin_write().await.unwrap();
        let given = projects::ActiveModel {
            id: Set(docs),
            team_id: Set(other.id.clone()),
            ..Default::default()
        };
        given.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(address(&cx, &page).await, None);
        assert_eq!(address(&cx, &web).await.as_deref(), Some("web.shop.com"));
    })
    .await;
}
