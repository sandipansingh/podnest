use podnest_db::{
    Db,
    entities::{environments, jobs},
    sea_orm::QueryOrder,
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::{
        projects::CreateProject,
        services::{CreateService, DeleteService},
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

async fn app(cx: &Cx, team: &Team, name: &str) -> String {
    let project = act(cx, &team.owner, CreateProject::new(&team.id, name)).await.0;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    act(cx, &team.owner, CreateService::new(environment.id, ServiceKind::App, name)).await.0.id
}

async fn rows(db: &Db) -> Vec<domains::Model> {
    let rows = domains::Entity::find().order_by_asc(domains::Column::Host);
    rows.all(db.read()).await.unwrap()
}

fn headers(all: &[(&str, &str)]) -> BTreeMap<String, String> {
    all.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
}

/// As if `engine` had looked and it leads here.
async fn activate(db: &Db, id: &str) {
    let tx = db.begin_write().await.unwrap();
    let mut row = find(&tx, id).await.unwrap().into_active_model();
    row.status = Set(ACTIVE.to_owned());
    row.update(&*tx).await.unwrap();
    save(&tx, id, &Check { ready: true, ..Default::default() }).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_new_domain_waits_until_engine_looked() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let (made, event) = act(&cx, &team.admin, CreateDomain::new(&app, " WWW.Shop.com. ")).await;
        let row = &rows(&db).await[0];
        assert_eq!((&*row.id, &*row.host, &*row.path), (&*made.id, "www.shop.com", "/"));
        assert_eq!(row.status, WAITING);
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(jobs[0].payload.0, json!({ "handler": LOOK, "service_id": app }));

        undo(&cx, &team.admin, &event).await.unwrap();
        assert!(rows(&db).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn one_name_has_one_owner() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (shop, blog) = (app(&cx, &team, "shop").await, app(&cx, &team, "blog").await);
        let other = Team::add(&cx, "other").await;
        let theirs = app(&cx, &other, "theirs").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await.0.id;
        activate(&db, &id).await;

        let again = |service: &str| CreateDomain::new(service, "SHOP.com");
        let said = run(&cx, &team.owner, again(&shop)).await.unwrap_err().public_message();
        assert!(said.contains("This app"), "{said}");
        let said = run(&cx, &team.owner, again(&blog)).await.unwrap_err().public_message();
        assert!(said.contains("belongs to shop"), "{said}");
        // Another team learns nothing about the app.
        let said = run(&cx, &other.owner, again(&theirs)).await.unwrap_err().public_message();
        assert!(said.contains("in use") && !said.contains("belongs"), "{said}");

        act(&cx, &team.owner, DeleteService { id: shop }).await;
        let said = run(&cx, &team.owner, again(&blog)).await.unwrap_err().public_message();
        assert!(said.contains("bin"), "{said}");
        assert_eq!(rows(&db).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_name_that_only_waits_does_not_stand_in_the_way_of_another_team() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        assert!(!needs_proof(db.read()).await.unwrap(), "there is nobody else");
        let other = Team::add(&cx, "other").await;
        assert!(needs_proof(db.read()).await.unwrap());
        let (shop, theirs) = (app(&cx, &team, "shop").await, app(&cx, &other, "theirs").await);
        act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await;
        act(&cx, &other.owner, CreateDomain::new(&theirs, "shop.com")).await;
        let both = rows(&db).await;
        assert_eq!(both.len(), 2);
        // Only one of them can get the visitors.
        activate(&db, &both[0].id).await;
        let tx = db.begin_write().await.unwrap();
        let mut second = both[1].clone().into_active_model();
        second.status = Set(ACTIVE.to_owned());
        assert!(second.update(&*tx).await.is_err());
        assert_ne!(proof_value(&team.id), proof_value(&other.id));
    })
    .await;
}

#[tokio::test]
async fn a_change_keeps_what_it_does_not_name() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let mut new = CreateDomain::new(&app, "shop.com");
        new.port = Some(4000);
        new.redirect_to = Some("Shop.example.".into());
        let id = act(&cx, &team.owner, new).await.0.id;
        activate(&db, &id).await;

        let mut change = ChangeDomain::new(&id);
        change.redirect_to = Some(None);
        change.headers = Some(headers(&[("X-Frame-Options", "DENY")]));
        let event = act(&cx, &team.admin, change).await.1;
        let row = &rows(&db).await[0];
        assert_eq!((row.port, &row.redirect_to), (Some(4000), &None));
        assert_eq!(row.headers.0, json!({ "X-Frame-Options": "DENY" }));
        assert_eq!(row.status, ACTIVE, "it still leads here");
        let jobs = jobs::Entity::find().order_by_desc(jobs::Column::Id).all(db.read()).await;
        assert!(jobs.unwrap().iter().any(|job| job.payload.0["handler"] == APPLY));

        undo(&cx, &team.admin, &event).await.unwrap();
        let row = &rows(&db).await[0];
        assert_eq!(row.redirect_to.as_deref(), Some("shop.example"));
        assert_eq!(row.headers.0, json!({}));
    })
    .await;
}

#[tokio::test]
async fn a_removed_domain_comes_back_as_it_was() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let mut new = CreateDomain::new(&app, "shop.com");
        new.headers = headers(&[("X-A", "1")]);
        new.path = "/shop".into();
        let id = act(&cx, &team.owner, new).await.0.id;
        activate(&db, &id).await;
        let before = rows(&db).await;
        assert_eq!(checks(db.read(), [&*id]).await.unwrap().len(), 1);

        let event = act(&cx, &team.owner, DeleteDomain { id: id.clone() }).await.1;
        assert!(rows(&db).await.is_empty());
        assert!(checks(db.read(), [&*id]).await.unwrap().is_empty());

        undo(&cx, &team.owner, &event).await.unwrap();
        // It may lead elsewhere by now, so engine looks again first.
        let expected = domains::Model { status: WAITING.into(), ..before[0].clone() };
        assert_eq!(rows(&db).await, [expected]);
    })
    .await;
}

#[tokio::test]
async fn what_makes_no_sense_is_refused_with_its_field() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let mut old = CreateDomain::new(&app, "old.com");
        old.redirect_to = Some("shop.com".into());
        let old = act(&cx, &team.owner, old).await.0.id;
        activate(&db, &old).await;

        type Edit = fn(&mut CreateDomain);
        let cases: [(&str, Edit); 7] = [
            ("host", |new| new.host = "10.0.0.1".into()),
            ("path", |new| new.path = "shop".into()),
            ("port", |new| new.port = Some(0)),
            ("port", |new| new.port = Some(70000)),
            ("redirect_to", |new| new.redirect_to = Some("shop.com".into())),
            // Visitors would go round in circles.
            ("redirect_to", |new| new.redirect_to = Some("old.com".into())),
            ("headers", |new| new.headers = headers(&[("X", "a\nb")])),
        ];
        for (field, edit) in cases {
            let mut new = CreateDomain::new(&app, "shop.com");
            edit(&mut new);
            match run(&cx, &team.owner, new).await {
                Err(Error::Invalid { field: found, .. }) => assert_eq!(found, field),
                other => panic!("{field}: {other:?}"),
            }
        }
        assert_eq!(rows(&db).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn members_strangers_and_an_ai_cannot_do_it_alone() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&app, "shop.com")).await.0.id;
        let new = || CreateDomain::new(&app, "new.com");
        let refused = run(&cx, &team.member, new()).await.unwrap_err();
        assert!(matches!(refused, Error::Forbidden { .. }), "{refused:?}");
        let stranger = Team::add(&cx, "other").await.owner;
        let refused = run(&cx, &stranger, new()).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused:?}");
        let refused = run(&cx, &stranger, DeleteDomain { id: id.clone() }).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused:?}");

        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        assert!(matches!(run(&cx, &ai, new()).await.unwrap(), Outcome::Waiting { .. }));
        let mut away = ChangeDomain::new(&id);
        away.redirect_to = Some(Some("evil.example".into()));
        assert!(matches!(run(&cx, &ai, away).await.unwrap(), Outcome::Waiting { .. }));
        let gone = run(&cx, &ai, DeleteDomain { id }).await.unwrap();
        assert!(matches!(gone, Outcome::Waiting { .. }));
        assert_eq!(rows(&db).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn compose_projects_have_domains_and_databases_do_not() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        for (kind, works) in [
            (ServiceKind::Compose, true),
            (ServiceKind::Template, true),
            (ServiceKind::Database, false),
        ] {
            let name = format!("{kind:?}").to_lowercase();
            let id = app(&cx, &team, &name).await;
            let tx = db.begin_write().await.unwrap();
            let mut row = Found::find(&*tx, &id).await.unwrap().service.into_active_model();
            row.kind = Set(kind);
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let done = run(&cx, &team.owner, CreateDomain::new(id, format!("{name}.com"))).await;
            assert_eq!(done.is_ok(), works, "{name}");
        }
    })
    .await;
}
