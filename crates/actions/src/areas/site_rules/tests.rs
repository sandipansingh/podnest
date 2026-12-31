use podnest_db::{
    Db,
    entities::{audit_events, environments, jobs, plans, undo_steps},
    sea_orm::{ActiveModelTrait, IntoActiveModel},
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

const PASSWORD: &str = "correct horse";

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

fn login(password: &str) -> Login {
    Login::new("guest", &Secret::from(password)).unwrap()
}

fn locked(id: &str) -> ChangeSiteRules {
    ChangeSiteRules { login: Some(Some(login(PASSWORD))), ..ChangeSiteRules::new(id) }
}

fn one(name: &str, value: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(name.to_owned(), value.to_owned())])
}

async fn rules(cx: &Cx, id: &str) -> Rules {
    all(cx).await.unwrap().remove(id).unwrap_or_default()
}

/// Everything in the tables that people can read, or that end up in a backup.
async fn everything(db: &Db) -> String {
    let read = db.read();
    format!(
        "{:?} {:?} {:?} {:?} {:?}",
        audit_events::Entity::find().all(read).await.unwrap(),
        undo_steps::Entity::find().all(read).await.unwrap(),
        plans::Entity::find().all(read).await.unwrap(),
        jobs::Entity::find().all(read).await.unwrap(),
        settings::Entity::find().all(read).await.unwrap(),
    )
}

#[tokio::test]
async fn a_change_keeps_what_it_does_not_name_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        assert_eq!(rules(&cx, &id).await, Rules::default());

        act(&cx, &team.admin, locked(&id)).await;
        let mut change = ChangeSiteRules::new(&id);
        change.maintenance = Some(true);
        change.block_ips = Some(vec![
            "10.1.2.3/8".into(),
            " 2001:DB8::1 ".into(),
            "::ffff:203.0.113.9/120".into(),
        ]);
        change.headers = Some(one("X-Frame-Options", "DENY"));
        change.pages = Some(one("404", "<h1>Gone</h1>"));
        let event = act(&cx, &team.admin, change).await.1;
        let now = rules(&cx, &id).await;
        assert!(now.maintenance && now.allow_ips.is_empty());
        assert_eq!(now.block_ips, ["10.0.0.0/8", "2001:db8::1", "203.0.113.0/24"]);
        assert_eq!(now.headers, one("X-Frame-Options", "DENY"));
        let kept = now.login.unwrap();
        assert_eq!(kept.username, "guest");
        assert!(bcrypt::verify(PASSWORD, kept.hash.expose()).unwrap());

        undo(&cx, &team.admin, &event).await.unwrap();
        let before = Rules { login: Some(kept), ..Default::default() };
        assert_eq!(rules(&cx, &id).await, before);
    })
    .await;
}

#[tokio::test]
async fn undo_brings_back_the_old_password_and_only_if_nothing_is_newer() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        act(&cx, &team.admin, locked(&id)).await;
        let new = || ChangeSiteRules {
            login: Some(Some(login("another one"))),
            ..ChangeSiteRules::new(&id)
        };
        let second = act(&cx, &team.admin, new()).await.1;
        // The same name, but another password.
        let third = act(&cx, &team.admin, new()).await.1;
        let refused = undo(&cx, &team.admin, &second).await.unwrap_err();
        assert!(matches!(refused, Error::Conflict { .. }), "{refused:?}");
        undo(&cx, &team.admin, &third).await.unwrap();
        undo(&cx, &team.admin, &second).await.unwrap();
        let hash = rules(&cx, &id).await.login.unwrap().hash;
        assert!(bcrypt::verify(PASSWORD, hash.expose()).unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_password_and_its_hash_are_nowhere_to_read() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        act(&cx, &team.admin, locked(&id)).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        assert!(matches!(run(&cx, &ai, locked(&id)).await.unwrap(), Outcome::Waiting { .. }));
        let off = ChangeSiteRules { login: Some(None), ..ChangeSiteRules::new(&id) };
        act(&cx, &team.admin, off).await;
        let text = everything(&db).await;
        assert!(text.contains("guest"));
        assert!(!text.contains(PASSWORD) && !text.contains("$2"), "{text}");
        assert!(!format!("{:?}", login(PASSWORD)).contains("$2"));
    })
    .await;
}

#[tokio::test]
async fn an_ai_cannot_open_a_site_by_itself() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        act(&cx, &team.admin, locked(&id)).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let off = ChangeSiteRules { login: Some(None), ..ChangeSiteRules::new(&id) };
        let Outcome::Waiting { change, .. } = run(&cx, &ai, off).await.unwrap() else {
            panic!("it did not wait");
        };
        assert!(change.warnings[0].contains("without a password"), "{:?}", change.warnings);
        assert!(rules(&cx, &id).await.login.is_some());
    })
    .await;
}

#[tokio::test]
async fn only_people_who_may_change_the_service_change_its_rules() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        let refused = run(&cx, &team.member, locked(&id)).await.unwrap_err();
        assert!(matches!(refused, Error::Forbidden { .. }), "{refused:?}");
        let stranger = Team::add(&cx, "other").await;
        let refused = run(&cx, &stranger.owner, locked(&id)).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused:?}");
        assert!(all(&cx).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn every_change_tells_engine_to_change_the_routes() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        act(&cx, &team.admin, locked(&id)).await;
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        let wanted = json!({ "handler": APPLY, "service_id": id });
        assert!(jobs.iter().any(|job| job.payload.0 == wanted));
    })
    .await;
}

#[tokio::test]
async fn what_cannot_work_is_refused_with_its_field() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        let new = || ChangeSiteRules::new(&id);
        let ip = |text: &str| Some(vec![text.to_owned()]);
        let mut wrong = Vec::new();
        for text in [
            "",
            "shop.com",
            "10.0.0.1/33",
            "10.0.0.1/-1",
            "::/129",
            "{env.HOME}",
            "1.2.3",
            "fe80::1%eth0",
            "1.2.3.4/+8",
        ] {
            wrong.push(("allow_ips", ChangeSiteRules { allow_ips: ip(text), ..new() }));
            wrong.push(("block_ips", ChangeSiteRules { block_ips: ip(text), ..new() }));
        }
        let many = (0..=u16::try_from(MOST_ADDRESSES).unwrap())
            .map(|n| format!("10.0.{}.{}", n >> 8, n & 255));
        wrong.push(("allow_ips", ChangeSiteRules { allow_ips: Some(many.collect()), ..new() }));
        let long = "a".repeat(LONGEST_PAGE + 1);
        for (name, page) in
            [("200", "a"), ("4xx", "a"), ("600", "a"), ("+404", "a"), ("404", ""), ("404", &*long)]
        {
            wrong.push(("pages", ChangeSiteRules { pages: Some(one(name, page)), ..new() }));
        }
        for (name, value) in [
            ("", "a"),
            ("A B", "a"),
            ("Content-Length", "5"),
            ("X", "a\r\nY: b"),
            ("set-cookie", "podnest_session=1"),
        ] {
            wrong.push(("headers", ChangeSiteRules { headers: Some(one(name, value)), ..new() }));
        }
        for (field, change) in wrong {
            let error = run(&cx, &team.owner, change).await.unwrap_err();
            assert!(matches!(&error, Error::Invalid { field: f, .. } if f == field), "{error:?}");
        }
        assert!(all(&cx).await.unwrap().is_empty());
    })
    .await;
}

#[test]
fn a_name_or_password_that_browsers_cannot_send_is_refused() {
    let long = "a".repeat(73);
    for (name, password) in [
        ("", PASSWORD),
        ("a:b", PASSWORD),
        ("{env.HOME}", PASSWORD),
        ("a", "short"),
        ("a", &long),
        ("a", "with a\nline"),
    ] {
        assert!(Login::new(name, &Secret::from(password)).is_err(), "{name} {password}");
    }
}

#[tokio::test]
async fn a_copy_is_as_closed_as_its_original_but_not_in_maintenance() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (from, to) = (app(&cx, &team, "shop").await, app(&cx, &team, "copy").await);
        let mut change = locked(&from);
        change.maintenance = Some(true);
        change.allow_ips = Some(vec!["10.0.0.1".into()]);
        act(&cx, &team.admin, change).await;
        let tx = db.begin_write().await.unwrap();
        copy(&cx, &tx, &from, &to).await.unwrap();
        tx.commit().await.unwrap();
        let wanted = Rules { maintenance: false, ..rules(&cx, &from).await };
        assert_eq!(rules(&cx, &to).await, wanted);

        // Brought up to date later, it keeps what a person closed only here.
        let mut change = locked(&to);
        change.block_ips = Some(vec!["10.0.0.9".into()]);
        act(&cx, &team.admin, change).await;
        let own = rules(&cx, &to).await;
        let open = ChangeSiteRules {
            login: Some(None),
            allow_ips: Some(vec![]),
            block_ips: Some(vec!["10.0.0.8".into()]),
            ..ChangeSiteRules::new(&from)
        };
        act(&cx, &team.admin, open).await;
        let tx = db.begin_write().await.unwrap();
        copy(&cx, &tx, &from, &to).await.unwrap();
        tx.commit().await.unwrap();
        let now = rules(&cx, &to).await;
        assert_eq!((now.login, now.allow_ips), (own.login, own.allow_ips));
        assert_eq!(now.block_ips, ["10.0.0.8", "10.0.0.9"]);
    })
    .await;
}

async fn damage(cx: &Cx, id: &str, value: Option<Value>, sealed: Option<&str>) {
    let tx = cx.db.begin_write().await.unwrap();
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(id)));
    let mut row = row.one(&*tx).await.unwrap().unwrap().into_active_model();
    row.value_sealed = Set(sealed.map(|text| text.to_owned().into()));
    if let Some(value) = value {
        row.value = Set(Some(Json(value)));
    }
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn rules_that_cannot_be_read_close_the_site_until_somebody_repairs_them() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        act(&cx, &team.admin, locked(&id)).await;
        for sealed in [Some("x"), None] {
            damage(&cx, &id, None, sealed).await;
            assert_eq!(rules(&cx, &id).await, Rules::closed());
        }
        let other = ChangeSiteRules { maintenance: Some(true), ..ChangeSiteRules::new(&id) };
        let said = run(&cx, &team.admin, other).await.unwrap_err().public_message();
        assert!(said.contains("password"), "{said}");
        act(&cx, &team.admin, locked(&id)).await;
        assert!(rules(&cx, &id).await.login.is_some());

        damage(&cx, &id, Some(json!({ "allow_ips": 5 })), None).await;
        assert_eq!(rules(&cx, &id).await, Rules::closed());
        let open = ChangeSiteRules { block_ips: Some(vec![]), ..ChangeSiteRules::new(&id) };
        act(&cx, &team.admin, open).await;
        assert_eq!(rules(&cx, &id).await, Rules::default());
    })
    .await;
}

#[tokio::test]
async fn whoever_approves_a_new_password_is_told_so() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        act(&cx, &team.admin, locked(&id)).await;
        let change = crate::preview(&cx, &team.admin, locked(&id)).await.unwrap();
        assert_eq!(change.warnings, ["The name or password changes."]);
    })
    .await;
}

#[tokio::test]
async fn a_service_in_the_bin_keeps_its_rules() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, "shop").await;
        act(&cx, &team.admin, locked(&id)).await;
        let event = act(&cx, &team.owner, DeleteService { id: id.clone() }).await.1;
        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(rules(&cx, &id).await.login.is_some());
    })
    .await;
}
