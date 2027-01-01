use podnest_db::{
    entities::{environments, services},
    sea_orm::sea_query::Expr,
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, LOCAL_SERVER, Outcome, areas::projects::CreateProject, run, testing::Team,
    undo,
};

async fn service(cx: &Cx, team: &Team, kind: ServiceKind) -> String {
    let project = CreateProject::new(&team.id, "Shop");
    let project = done(run(cx, &team.owner, project).await).0;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let id = new_id("svc");
    let tx = cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(environment.id),
        server_id: Set(LOCAL_SERVER.to_owned()),
        kind: Set(kind),
        name: Set("secret-codename".to_owned()),
        slug: Set(id.clone()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn page(cx: &Cx, team: &Team) -> String {
    done(run(cx, &team.owner, CreateStatusPage::new(&team.id, "My Shop").unwrap()).await).0.id
}

async fn saved(cx: &Cx, id: &str) -> StatusPage {
    read(cx.db.read(), id).await.unwrap().unwrap()
}

fn shown(service_id: &str, name: &str) -> ShownApp {
    ShownApp { service_id: service_id.to_owned(), name: name.to_owned() }
}

fn apps(id: &str, apps: &[ShownApp]) -> ChangeStatusPage {
    ChangeStatusPage { id: id.to_owned(), apps: Some(apps.to_vec()), ..Default::default() }
}

#[tokio::test]
async fn a_new_page_is_off_and_its_address_cannot_be_guessed() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (first, second) = (page(&cx, &team).await, page(&cx, &team).await);
        assert!(first.starts_with("my-shop-") && first.len() == "my-shop-".len() + RANDOM);
        assert_ne!(first, second);
        assert!(!saved(&cx, &first).await.on);
        assert!(read(cx.db.read(), "my-shop").await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn every_change_can_be_undone() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let app = service(&cx, &team, ServiceKind::App).await;
        let id = page(&cx, &team).await;
        let empty = saved(&cx, &id).await;

        let change = ChangeStatusPage {
            id: id.clone(),
            name: Some("Shop status".into()),
            about: Some("Line one\r\nLine two ".into()),
            on: Some(true),
            apps: Some(vec![shown(&app, " Website ")]),
        };
        let changed = done(run(&cx, &team.admin, change).await).1;
        let full = saved(&cx, &id).await;
        assert_eq!((full.name.as_str(), full.on), ("Shop status", true));
        assert_eq!(full.about, "Line one\nLine two");
        assert_eq!(full.apps, [shown(&app, "Website")]);

        // What is missing stays.
        let off = ChangeStatusPage { id: id.clone(), on: Some(false), ..Default::default() };
        let off = done(run(&cx, &team.admin, off).await).1;
        assert_eq!(saved(&cx, &id).await, StatusPage { on: false, ..full.clone() });
        undo(&cx, &team.admin, &off).await.unwrap();
        assert_eq!(saved(&cx, &id).await, full);

        let delete = DeleteStatusPage { id: id.clone() };
        let deleted = done(run(&cx, &team.admin, delete).await).1;
        assert!(read(cx.db.read(), &id).await.unwrap().is_none());
        undo(&cx, &team.admin, &deleted).await.unwrap();
        assert_eq!(saved(&cx, &id).await, full);

        undo(&cx, &team.admin, &changed).await.unwrap();
        assert_eq!(saved(&cx, &id).await, empty);
    })
    .await;
}

#[tokio::test]
async fn notes_are_written_changed_deleted_and_undone() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = page(&cx, &team).await;
        let write = WriteStatusNote::new(
            id.clone(),
            NoteKind::Problem,
            "Checkout is slow".into(),
            "<b>We look</b> into it".into(),
        );
        let (note, written) = done(run(&cx, &team.admin, write).await);
        let first = saved(&cx, &id).await.notes;
        assert_eq!(first[0].at, cx.clock.now_ms());
        assert_eq!((first.len(), first[0].over_at), (1, None));

        team.clock.advance(std::time::Duration::from_secs(60));
        let solve = WriteStatusNote::change(
            id.clone(),
            note.id.clone(),
            NoteKind::Problem,
            "Checkout works again".into(),
            String::new(),
            true,
        );
        let solved = done(run(&cx, &team.admin, solve).await).1;
        let now = saved(&cx, &id).await.notes;
        assert_eq!((now[0].at, now[0].over_at), (first[0].at, Some(cx.clock.now_ms())));

        let delete = DeleteStatusNote { page_id: id.clone(), note_id: note.id.clone() };
        let deleted = done(run(&cx, &team.admin, delete).await).1;
        assert!(saved(&cx, &id).await.notes.is_empty());
        undo(&cx, &team.admin, &deleted).await.unwrap();
        assert_eq!(saved(&cx, &id).await.notes, now);
        undo(&cx, &team.admin, &solved).await.unwrap();
        assert_eq!(saved(&cx, &id).await.notes, first);
        undo(&cx, &team.admin, &written).await.unwrap();
        assert!(saved(&cx, &id).await.notes.is_empty());

        // A note that is gone is not made again by changing it.
        let late = WriteStatusNote::change(
            id.clone(),
            note.id,
            NoteKind::Info,
            "Late".into(),
            String::new(),
            false,
        );
        assert!(run(&cx, &team.admin, late).await.is_err());
        for title in ["", " ", "two\nlines"] {
            let wrong =
                WriteStatusNote::new(id.clone(), NoteKind::Info, title.into(), String::new());
            assert!(run(&cx, &team.admin, wrong).await.is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn only_apps_of_the_own_team_can_be_shown() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let own = service(&cx, &team, ServiceKind::App).await;
        let foreign = service(&cx, &other, ServiceKind::App).await;
        let database = service(&cx, &team, ServiceKind::Database).await;
        let id = page(&cx, &team).await;

        let error = run(&cx, &team.owner, apps(&id, &[shown(&foreign, "Theirs")])).await;
        assert!(matches!(error.unwrap_err(), Error::NotFound { .. }));
        assert!(run(&cx, &team.owner, apps(&id, &[shown(&database, "Data")])).await.is_err());
        assert!(run(&cx, &team.owner, apps(&id, &[shown(&own, "  ")])).await.is_err());
        let twice = [shown(&own, "One"), shown(&own, "Two")];
        assert!(run(&cx, &team.owner, apps(&id, &twice)).await.is_err());
        assert!(run(&cx, &team.member, apps(&id, &[shown(&own, "Shop")])).await.is_err());
        let error = run(&cx, &other.owner, apps(&id, &[])).await.unwrap_err();
        assert!(matches!(error, Error::NotFound { .. }));
        run(&cx, &team.owner, apps(&id, &[shown(&own, "Shop")])).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_app_in_the_bin_does_not_block_its_page() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let a = service(&cx, &team, ServiceKind::App).await;
        let b = service(&cx, &team, ServiceKind::App).await;
        let c = service(&cx, &team, ServiceKind::App).await;
        let id = page(&cx, &team).await;
        let both_apps = [shown(&a, "A"), shown(&b, "B")];
        run(&cx, &team.owner, apps(&id, &both_apps)).await.unwrap();

        let binned = async |ids: &[&String]| {
            let tx = cx.db.begin_write().await.unwrap();
            services::Entity::update_many()
                .col_expr(services::Column::DeletedAt, Expr::value(5))
                .filter(services::Column::Id.is_in(ids.iter().copied()))
                .exec(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        binned(&[&b, &c]).await;
        let renamed = [shown(&a, "New"), shown(&b, "B")];
        let change = done(run(&cx, &team.owner, apps(&id, &renamed)).await).1;
        assert_eq!(saved(&cx, &id).await.apps, renamed);
        undo(&cx, &team.owner, &change).await.unwrap();
        assert_eq!(saved(&cx, &id).await.apps, both_apps);

        // The other rules still hold for it.
        let twice = [shown(&b, "One"), shown(&b, "Two")];
        assert!(run(&cx, &team.owner, apps(&id, &twice)).await.is_err());
        // One that was not on the page cannot come from the bin.
        let new = [shown(&a, "A"), shown(&c, "C")];
        let error = run(&cx, &team.owner, apps(&id, &new)).await.unwrap_err();
        assert!(matches!(error, Error::NotFound { .. }));

        // One that is gone for good leaves the page.
        let tx = cx.db.begin_write().await.unwrap();
        services::Entity::delete_by_id(&b).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        run(&cx, &team.owner, apps(&id, &renamed)).await.unwrap();
        assert_eq!(saved(&cx, &id).await.apps, [shown(&a, "New")]);
        let error = run(&cx, &team.owner, apps(&id, &renamed)).await.unwrap_err();
        assert!(matches!(error, Error::NotFound { .. }));
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_approval_to_publish_anything() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = page(&cx, &team).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let on = ChangeStatusPage { id: id.clone(), on: Some(true), ..Default::default() };
        assert!(matches!(run(&cx, &ai, on).await.unwrap(), Outcome::Waiting { .. }));
        let note = WriteStatusNote::new(id.clone(), NoteKind::Info, "Hello".into(), String::new());
        assert!(matches!(run(&cx, &ai, note).await.unwrap(), Outcome::Waiting { .. }));
        assert!(!saved(&cx, &id).await.on);
    })
    .await;
}

#[tokio::test]
async fn a_team_has_a_limit_of_pages() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for _ in 0..MOST_PAGES {
            page(&cx, &team).await;
        }
        let more = CreateStatusPage::new(&team.id, "One more").unwrap();
        assert!(run(&cx, &team.owner, more).await.is_err());
        let other = Team::add(&cx, "other").await;
        page(&cx, &other).await;
    })
    .await;
}

#[tokio::test]
async fn all_notes_together_have_a_limit_also_for_undo() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = page(&cx, &team).await;
        let long = || {
            let text = "ä".repeat(2000);
            WriteStatusNote::new(id.clone(), NoteKind::Info, "News".into(), text)
        };
        let first = done(run(&cx, &team.owner, long()).await).0.id;
        for _ in 1..24 {
            done(run(&cx, &team.owner, long()).await);
        }
        let full = run(&cx, &team.owner, long()).await;
        assert!(matches!(full, Err(Error::Conflict { .. })));

        // Without this, deleting, writing and undoing in turns would fill it without end.
        let delete = DeleteStatusNote { page_id: id.clone(), note_id: first };
        let deleted = done(run(&cx, &team.owner, delete).await).1;
        done(run(&cx, &team.owner, long()).await);
        assert!(undo(&cx, &team.owner, &deleted).await.is_err());
        assert_eq!(saved(&cx, &id).await.notes.len(), 24);
    })
    .await;
}
