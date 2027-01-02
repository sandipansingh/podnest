use podnest_core::Secret;
use podnest_db::{
    Db,
    entities::{environments, jobs, members, services},
    kinds::ConnectionKind,
    sea_orm::QueryOrder,
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::{
        connections::{CreateConnection, DeleteConnection},
        projects::CreateProject,
        services::{CreateService, DeleteService},
        site_rules::{ChangeSiteRules, Redirect},
        teams::{members::ChangeMember, roles::CreateRole},
        visitor_access,
    },
    preview, run,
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
async fn a_domain_answers_without_https_only_if_wanted_and_without_a_sign_in() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&app, "shop.com")).await.0.id;
        assert!(!plain_http(&rows(&db).await[0]), "off by default");

        let mut change = ChangeDomain::new(&id);
        change.plain_http = Some(true);
        act(&cx, &team.admin, change).await;
        assert!(plain_http(&rows(&db).await[0]));
        // Another change keeps it, and so does taking back a deletion.
        let mut other = ChangeDomain::new(&id);
        other.port = Some(Some(4000));
        act(&cx, &team.admin, other).await;
        let removed = act(&cx, &team.admin, DeleteDomain { id: id.clone() }).await.1;
        undo(&cx, &team.admin, &removed).await.unwrap();
        assert!(plain_http(&rows(&db).await[0]));
        let mut off = ChangeDomain::new(&id);
        off.plain_http = Some(false);
        let off = act(&cx, &team.admin, off).await.1;
        assert!(!plain_http(&rows(&db).await[0]));
        undo(&cx, &team.admin, &off).await.unwrap();
        assert!(plain_http(&rows(&db).await[0]));

        let refused = async || {
            let mut change = ChangeDomain::new(&id);
            change.plain_http = Some(true);
            run(&cx, &team.admin, change).await.map(drop).unwrap_err().public_message()
        };
        // Each app that answers at the domain counts.
        let api = self::app(&cx, &team, "api").await;
        let part = Part { path: "/api".into(), service_id: api.clone(), port: None, strip: false };
        act(&cx, &team.owner, ChangeParts { id: id.clone(), parts: vec![part] }).await;
        let mut rules = site_rules::ChangeSiteRules::new(&api);
        let login = site_rules::Login::new("guest", &"correct horse".to_owned().into()).unwrap();
        rules.login = Some(Some(login));
        let closed = act(&cx, &team.owner, rules).await.1;
        assert!(refused().await.contains("The app at /api"));
        undo(&cx, &team.owner, &closed).await.unwrap();

        // So does what the whole project asks for.
        let environment = services::Entity::find_by_id(&app).one(db.read()).await.unwrap().unwrap();
        let shared = |access| visitor_access::SetVisitorAccess {
            scope: visitor_access::Scope::Environment(environment.environment_id.clone()),
            access,
        };
        let login = site_rules::Login::new("team", &"correct horse".to_owned().into()).unwrap();
        let access = Some(visitor_access::Access::Password { login });
        act(&cx, &team.owner, shared(access)).await;
        assert!(refused().await.contains("This app asks for"));
        act(&cx, &team.owner, shared(None)).await;

        act(&cx, &team.owner, gate::SetLoginGate { service_id: app.clone(), on: true }).await;
        assert!(refused().await.contains("sign-in"));
    })
    .await;
}

#[tokio::test]
async fn a_domain_is_switched_off_and_keeps_everything() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let mut new = CreateDomain::new(&app, "shop.com");
        new.headers = headers(&[("X-A", "1")]);
        let id = act(&cx, &team.owner, new).await.0.id;
        activate(&db, &id).await;
        let before = rows(&db).await;
        let switch = |is_off| SwitchDomain { id: id.clone(), is_off };
        assert!(run(&cx, &team.owner, switch(false)).await.is_err(), "it is on");

        let change = preview(&cx, &team.owner, switch(true)).await.unwrap();
        assert_eq!(change.warnings.len(), 1);
        let event = act(&cx, &team.owner, switch(true)).await.1;
        let off = domains::Model { is_off: true, ..before[0].clone() };
        assert_eq!(
            rows(&db).await,
            std::slice::from_ref(&off),
            "it stays proven, with its settings"
        );

        // A change does not switch it on, and neither does an undo of its removal.
        let mut change = ChangeDomain::new(&id);
        change.port = Some(Some(4000));
        act(&cx, &team.owner, change).await;
        assert!(rows(&db).await[0].is_off);
        let removed = act(&cx, &team.owner, DeleteDomain { id: id.clone() }).await.1;
        undo(&cx, &team.owner, &removed).await.unwrap();
        assert!(rows(&db).await[0].is_off);

        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(!rows(&db).await[0].is_off);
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

#[tokio::test]
async fn a_domain_of_a_project_keeps_the_service_that_somebody_chose() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        let wish = |service: &str| {
            let mut new = CreateDomain::new(&id, "shop.com");
            (new.service, new.port) = (Some(service.into()), Some(80));
            new
        };
        let error = preview(&cx, &team.owner, wish("api")).await.unwrap_err();
        assert!(matches!(error, Error::Invalid { ref field, .. } if field == "service"));
        let tx = db.begin_write().await.unwrap();
        let mut row = Found::find(&*tx, &id).await.unwrap().service.into_active_model();
        row.kind = Set(ServiceKind::Compose);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(preview(&cx, &team.owner, wish("a b")).await.is_err());

        let domain = act(&cx, &team.owner, wish("api")).await.0.id;
        let saved = async || rows(&db).await[0].service.clone();
        assert_eq!(saved().await.as_deref(), Some("api"));
        let change = |service: Option<&str>| {
            let mut change = ChangeDomain::new(&domain);
            change.service = Some(service.map(str::to_owned));
            change
        };
        let event = act(&cx, &team.owner, change(None)).await.1;
        assert_eq!(saved().await, None);
        // An older version wrote no service down, and its changes can still be taken back.
        assert!(!Wanted::of(&rows(&db).await[0]).describe().to_string().contains("service"));
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(saved().await.as_deref(), Some("api"));
        act(&cx, &team.owner, change(None)).await;
        let event = act(&cx, &team.owner, change(Some("web"))).await.1;
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(saved().await, None);

        act(&cx, &team.owner, change(Some("web"))).await;
        let event = act(&cx, &team.owner, DeleteDomain { id: domain.clone() }).await.1;
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(saved().await.as_deref(), Some("web"));
    })
    .await;
}

/// As if `engine` had looked: the name leads nowhere, and an account of the team holds it.
async fn offer(db: &Db, id: &str) {
    let account = DnsAccount {
        connection_id: "con_1".into(),
        name: "Our DNS".into(),
        zone_id: "z1".into(),
        zone: "shop.com".into(),
    };
    let check = Check { record: Some("A shop.com 203.0.113.7".into()), ..Default::default() };
    let tx = db.begin_write().await.unwrap();
    save(&tx, id, &check).await.unwrap();
    let row = domains::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
    let team_id = Found::find(&*tx, &row.service_id).await.unwrap().place.project.team_id;
    let records = Records { team_id, account: Some(account), ..Default::default() };
    save_records(&tx, id, &records).await.unwrap();
    tx.commit().await.unwrap();
}

async fn known(db: &Db, id: &str) -> Records {
    records(db.read(), [id]).await.unwrap().remove(id).unwrap_or_default()
}

#[tokio::test]
async fn a_dns_record_is_only_made_when_a_person_chooses_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&app, "shop.com")).await.0.id;
        let create = || CreateRecords { id: id.clone() };
        let refused = async || run(&cx, &team.owner, create()).await.unwrap_err().public_message();
        assert!(refused().await.contains("No DNS record is missing"), "nobody looked yet");
        offer(&db, &id).await;
        assert!(known(&db, &id).await.wanted.is_empty());

        let (_, event) = act(&cx, &team.owner, create()).await;
        assert_eq!(known(&db, &id).await.wanted, ["A shop.com 203.0.113.7"]);
        undo(&cx, &team.owner, &event).await.unwrap();
        let after = known(&db, &id).await;
        assert!(after.wanted.is_empty() && after.remove);

        // It leads here already, whoever made the record.
        let tx = db.begin_write().await.unwrap();
        let here = Check {
            record: Some("A shop.com 203.0.113.7".into()),
            leads_here: true,
            ..Default::default()
        };
        save(&tx, &id, &here).await.unwrap();
        tx.commit().await.unwrap();
        assert!(refused().await.contains("No DNS record is missing"));

        // An AI needs a person for it, and another team does not see it.
        offer(&db, &id).await;
        let mcp = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let waits = run(&cx, &mcp, create()).await.unwrap();
        assert!(matches!(waits, Outcome::Waiting { .. }));
        let other = Team::add(&cx, "other").await;
        assert!(matches!(run(&cx, &other.owner, create()).await, Err(Error::NotFound { .. })));
    })
    .await;
}

#[tokio::test]
async fn a_domain_without_an_account_says_what_to_do() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&app, "shop.com")).await.0.id;
        let tx = db.begin_write().await.unwrap();
        let check = Check { record: Some("A shop.com 203.0.113.7".into()), ..Default::default() };
        save(&tx, &id, &check).await.unwrap();
        tx.commit().await.unwrap();
        let said = run(&cx, &team.owner, CreateRecords { id: id.clone() }).await.unwrap_err();
        assert!(said.public_message().contains("No DNS account of this team holds shop.com"));
        let said = run(&cx, &team.owner, RemoveRecords { id }).await.unwrap_err();
        assert!(said.public_message().contains("made no DNS record"));
    })
    .await;
}

#[test]
fn a_record_is_missing_until_the_name_leads_here() {
    let check = Check { record: Some("A shop.com 203.0.113.8".into()), ..Default::default() };
    let proof = "TXT _podnest.shop.com podnest-team=1f".to_owned();
    let mut records = Records::default();
    assert_eq!(records.missing(&check), ["A shop.com 203.0.113.8"]);
    let here = Check { leads_here: true, proof: Some(proof.clone()), ..check.clone() };
    assert_eq!(records.missing(&here), [proof]);
    let account = DnsAccount {
        connection_id: "con_1".into(),
        name: "Our DNS".into(),
        zone_id: "z1".into(),
        zone: "shop.com".into(),
    };
    // It was made a moment ago, and the DNS does not say it yet.
    records.made.push(MadeRecord { record: "A shop.com 203.0.113.8".into(), account, sure: true });
    assert!(records.missing(&check).is_empty());
}

/// The account holds a domain of the whole team.
#[tokio::test]
async fn whoever_may_only_change_projects_does_not_write_into_the_teams_dns() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, "shop").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&app, "shop.com")).await.0.id;
        offer(&db, &id).await;
        let member = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        let member = member.one(db.read()).await.unwrap().unwrap();
        let give = async |name: &str, permissions: &[&str]| {
            let permissions = permissions.iter().map(ToString::to_string).collect();
            let role = CreateRole::new(&team.id, name, permissions);
            let role_id = Some(act(&cx, &team.owner, role).await.0.id);
            let change = ChangeMember { role_id, ..ChangeMember::new(&member.id) };
            act(&cx, &team.owner, change).await;
        };
        let create = || CreateRecords { id: id.clone() };
        let remove = || RemoveRecords { id: id.clone() };
        let domains = ["projects.*", "services.*", "domains.*"];
        give("Builders", &domains).await;
        assert_eq!(run(&cx, &team.member, create()).await.unwrap_err().code(), "forbidden");
        act(&cx, &team.owner, create()).await;
        assert_eq!(run(&cx, &team.member, remove()).await.unwrap_err().code(), "forbidden");
        give("Keepers", &[&domains[..], &["connections.read"]].concat()).await;
        act(&cx, &team.member, remove()).await;
        offer(&db, &id).await;
        act(&cx, &team.member, create()).await;
    })
    .await;
}

#[tokio::test]
async fn a_star_needs_a_name_that_no_other_team_uses_below_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (shop, blog) = (app(&cx, &team, "shop").await, app(&cx, &team, "blog").await);
        let other = Team::add(&cx, "other").await;
        let theirs = app(&cx, &other, "theirs").await;
        let star = || CreateDomain::new(&theirs, "*.shop.com");

        let exact = act(&cx, &team.owner, CreateDomain::new(&shop, "www.shop.com")).await.0.id;
        // One that only waits says nothing about the name.
        let made = act(&cx, &other.owner, star()).await.0.id;
        act(&cx, &other.owner, DeleteDomain { id: made }).await;
        activate(&db, &exact).await;
        let said = run(&cx, &other.owner, star()).await.unwrap_err().public_message();
        assert!(said.contains("Another team") && !said.contains("www"), "{said}");
        for fine in ["*.other.com", "*.a.shop.com"] {
            act(&cx, &other.owner, CreateDomain::new(&theirs, fine)).await;
        }
        // The same team may have both, also for two apps.
        act(&cx, &team.owner, CreateDomain::new(&blog, "*.shop.com")).await;
    })
    .await;
}

#[tokio::test]
async fn two_domains_never_lead_to_each_other_also_while_they_wait() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team, "shop").await;
        let blog = app(&cx, &team, "blog").await;
        let to = |app: &str, host: &str, to: &str| CreateDomain {
            redirect_to: Some(to.to_owned()),
            ..CreateDomain::new(app, host)
        };
        let bare = act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await.0.id;
        // Another app of the team counts too. Nobody looked at the DNS yet.
        act(&cx, &team.owner, to(&blog, "www.shop.com", "shop.com")).await;
        let mut back = ChangeDomain::new(&bare);
        back.redirect_to = Some(Some("www.shop.com".into()));
        let said = run(&cx, &team.owner, back).await.unwrap_err().public_message();
        assert!(said.contains("www.shop.com leads to another domain itself"), "{said}");

        // What another team only typed says nothing about the name.
        let other = Team::add(&cx, "other").await;
        let theirs = app(&cx, &other, "theirs").await;
        act(&cx, &other.owner, to(&theirs, "www.cafe.com", "cafe.com")).await;
        act(&cx, &team.owner, to(&shop, "cafe.com", "www.cafe.com")).await;
    })
    .await;
}

#[tokio::test]
async fn a_new_domain_does_not_close_a_circle_with_the_redirects_of_its_app() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team, "shop").await;
        let blog = app(&cx, &team, "blog").await;
        let mut rules = ChangeSiteRules::new(&shop);
        rules.redirects = Some(vec![Redirect {
            from: "/*".into(),
            to: "https://www.shop.com/*".into(),
            permanent: false,
        }]);
        act(&cx, &team.owner, rules).await;
        act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await;
        let add = |app: &str, host: &str| run(&cx, &team.owner, CreateDomain::new(app, host));
        for host in ["www.shop.com", "*.shop.com"] {
            let error = add(&shop, host).await.unwrap_err();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "host"), "{error:?}");
            let said = error.public_message();
            assert!(said.contains("www.shop.com") && said.contains("circle"), "{said}");
        }
        // Visitors of this name end up at the other app, whatever the star covers.
        let www = act(&cx, &team.owner, CreateDomain::new(&blog, "www.shop.com")).await.0.id;
        activate(&db, &www).await;
        add(&shop, "*.shop.com").await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_star_does_not_lead_in_a_circle() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team, "shop").await;
        let star = |to: &str| CreateDomain {
            redirect_to: Some(to.to_owned()),
            ..CreateDomain::new(&shop, "*.shop.com")
        };
        let said = run(&cx, &team.owner, star("www.shop.com")).await.unwrap_err().public_message();
        assert!(said.contains("circle"), "{said}");
        run(&cx, &team.owner, star("*.other.com")).await.unwrap_err();
        let www = act(&cx, &team.owner, CreateDomain::new(&shop, "www.shop.com")).await.0.id;
        activate(&db, &www).await;
        act(&cx, &team.owner, star("www.shop.com")).await;
    })
    .await;
}

#[tokio::test]
async fn the_certificate_of_a_star_waits_for_a_person() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team, "shop").await;
        let single = act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await.0.id;
        let id = act(&cx, &team.owner, CreateDomain::new(&shop, "*.shop.com")).await.0.id;
        let get = |id: &str| GetCertificate { id: id.to_owned() };
        let refused =
            async |id: &str| run(&cx, &team.owner, get(id)).await.unwrap_err().public_message();
        assert!(refused(&id).await.contains("No DNS account of this team holds shop.com"));
        assert!(refused(&single).await.contains("No DNS account of this team holds shop.com"));
        offer(&db, &single).await;
        let plan = preview(&cx, &team.owner, get(&single)).await.unwrap();
        assert!(plan.warnings[0].contains("_acme-challenge.shop.com "), "{:?}", plan.warnings);
        act(&cx, &team.owner, get(&single)).await;
        let stop = || StopCertificate { id: single.clone() };
        let said = preview(&cx, &team.owner, stop()).await.unwrap().warnings;
        assert!(said[0].contains("ports 80 and 443"), "{said:?}");
        act(&cx, &team.owner, stop()).await;
        offer(&db, &id).await;
        assert!(star_accounts(db.read()).await.unwrap().is_empty());

        // The account belongs to the team, so a right to the app alone is not enough.
        let needs = get(&id).needs(&db.begin_write().await.unwrap()).await.unwrap();
        assert_eq!(needs[0].0, "connections.read");

        // Just after a transfer, the old team's account is still noted.
        let ours = known(&db, &id).await;
        let old = Records { team_id: "team_old".into(), ..ours.clone() };
        for (records, says) in [(old, Some("No DNS account of this team")), (ours, None)] {
            let tx = db.begin_write().await.unwrap();
            save_records(&tx, &id, &records).await.unwrap();
            tx.commit().await.unwrap();
            if let Some(says) = says {
                assert!(refused(&id).await.contains(says));
            }
        }

        let (_, event) = act(&cx, &team.owner, get(&id)).await;
        let chosen = star_accounts(db.read()).await.unwrap().remove(&id).unwrap();
        assert_eq!((&*chosen.team_id, &*chosen.account.connection_id), (&*team.id, "con_1"));
        assert!(refused(&id).await.contains("already"));
        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(star_accounts(db.read()).await.unwrap().is_empty());
        run(&cx, &team.owner, StopCertificate { id: id.clone() }).await.unwrap_err();

        // Whoever deletes the account learns that the certificate ends.
        let settings = [("api_token".to_owned(), Some(Secret::from("secret-token".to_owned())))];
        let (kind, provider) = (ConnectionKind::Dns, "cloudflare".to_owned());
        let new = CreateConnection::new(
            team.id.clone(),
            kind,
            provider,
            "Our DNS".into(),
            settings.into(),
        );
        let connection = act(&cx, &team.owner, new).await.0.id;
        let mut records = known(&db, &id).await;
        records.account.as_mut().unwrap().connection_id.clone_from(&connection);
        let tx = db.begin_write().await.unwrap();
        save_records(&tx, &id, &records).await.unwrap();
        tx.commit().await.unwrap();
        let delete = || DeleteConnection { id: connection.clone() };
        assert!(preview(&cx, &team.owner, delete()).await.unwrap().warnings.is_empty());
        act(&cx, &team.owner, get(&id)).await;
        let said = preview(&cx, &team.owner, delete()).await.unwrap().warnings;
        assert!(said[0].contains("the certificate of *.shop.com"), "{said:?}");
    })
    .await;
}

#[tokio::test]
async fn only_an_owner_of_the_first_team_uses_a_name_without_the_check() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team, "shop").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await.0.id;
        let force = |id: &str| UseAnyway { id: id.to_owned() };
        for actor in [&team.admin, &team.member] {
            let refused = run(&cx, actor, force(&id)).await;
            assert!(matches!(refused, Err(Error::Forbidden { .. })), "{refused:?}");
        }
        // The Owner of another team does not decide about the checks of the install.
        let other = Team::add(&cx, "other").await;
        let theirs = app(&cx, &other, "theirs").await;
        let their_id = act(&cx, &other.owner, CreateDomain::new(&theirs, "theirs.com")).await.0.id;
        assert!(run(&cx, &other.owner, force(&their_id)).await.is_err());
        assert!(used_anyway(db.read()).await.unwrap().is_empty());

        let said = preview(&cx, &team.owner, force(&id)).await.unwrap().warnings;
        assert!(said[2].contains("_podnest.shop.com"), "{said:?}");
        let (_, event) = act(&cx, &team.owner, force(&id)).await;
        assert!(used_anyway(db.read()).await.unwrap().contains(&id));
        assert!(run(&cx, &team.owner, force(&id)).await.is_err(), "it is already so");
        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(used_anyway(db.read()).await.unwrap().is_empty());

        // Going back takes the name away again, unless its DNS leads here by now.
        for (leads_here, status) in [(false, WAITING), (true, ACTIVE)] {
            act(&cx, &team.owner, force(&id)).await;
            activate(&db, &id).await;
            let tx = db.begin_write().await.unwrap();
            save(&tx, &id, &Check { leads_here, ..Default::default() }).await.unwrap();
            tx.commit().await.unwrap();
            act(&cx, &team.owner, CheckAgain { id: id.clone() }).await;
            assert_eq!(rows(&db).await[0].status, status);
        }
        assert!(run(&cx, &team.owner, force(&id)).await.is_err(), "it leads here");

        // A new domain with the same name starts with the check.
        let tx = db.begin_write().await.unwrap();
        save(&tx, &id, &Check::default()).await.unwrap();
        tx.commit().await.unwrap();
        act(&cx, &team.owner, force(&id)).await;
        act(&cx, &team.owner, DeleteDomain { id }).await;
        assert!(used_anyway(db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn another_app_of_the_team_answers_at_a_path() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (shop, api) = (app(&cx, &team, "shop").await, app(&cx, &team, "api").await);
        let id = act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await.0.id;
        let part = |path: &str, service: &str| Part {
            path: path.into(),
            service_id: service.into(),
            port: None,
            strip: true,
        };
        let change = |parts: Vec<Part>| ChangeParts { id: id.clone(), parts };
        let refused = async |parts| {
            run(&cx, &team.owner, change(parts)).await.map(drop).unwrap_err().public_message()
        };
        for path in ["/", "api", "/a/../b", "/.podnest", "/.Podnest/gate", "/a b"] {
            refused(vec![part(path, &api)]).await;
        }
        assert!(refused(vec![part("/a", &api), part("/A/", &api)]).await.contains("twice"));
        assert!(refused(vec![part("/a", "svc_x")]).await.contains("does not exist"));

        let event = act(&cx, &team.owner, change(vec![part("/api", &api)])).await.1;
        assert_eq!(parts_of(&rows(&db).await[0]), [part("/api", &api)]);

        // It asks for the same as a domain of that app.
        let needs = async |parts| {
            let tx = cx.db.begin_write().await.unwrap();
            change(parts).needs(&tx).await.unwrap().len()
        };
        assert_eq!(needs(vec![part("/api", &api)]).await, 0, "it is there already");
        assert_eq!(needs(vec![part("/api", &api), part("/v2", &api)]).await, 1);

        // A login gate leads visitors back to the whole site, not to a part of it.
        let gate = async |on| {
            let gate = crate::areas::gate::SetLoginGate { service_id: api.clone(), on };
            act(&cx, &team.owner, gate).await;
        };
        gate(true).await;
        assert!(refused(vec![part("/v2", &api)]).await.contains("login gate"));

        // Removed and brought back, it has its parts again, without those that cannot answer now.
        let back = async || {
            let removed = act(&cx, &team.owner, DeleteDomain { id: id.clone() }).await.1;
            undo(&cx, &team.owner, &removed).await.unwrap();
            parts_of(&rows(&db).await[0])
        };
        gate(false).await;
        assert_eq!(back().await, [part("/api", &api)]);
        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(parts_of(&rows(&db).await[0]).is_empty());
        act(&cx, &team.owner, change(vec![part("/api", &api)])).await;
        gate(true).await;
        assert!(back().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn undo_leaves_a_domain_live_that_was_live_before() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team, "shop").await;
        let id = act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await.0.id;
        activate(&db, &id).await;
        let (_, event) = act(&cx, &team.owner, UseAnyway { id }).await;
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(rows(&db).await[0].status, ACTIVE);
    })
    .await;
}

#[tokio::test]
async fn an_app_of_another_team_gives_no_part() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let others = Team::add(&cx, "other").await;
        let (shop, theirs) = (app(&cx, &team, "shop").await, app(&cx, &others, "api").await);
        let id = act(&cx, &team.owner, CreateDomain::new(&shop, "shop.com")).await.0.id;
        let part = Part { path: "/api".into(), service_id: theirs, port: None, strip: false };
        assert!(run(&cx, &team.owner, ChangeParts { id, parts: vec![part] }).await.is_err());
    })
    .await;
}
