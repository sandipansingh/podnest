use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_db::{
    entities::{audit_events, environments},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, PaginatorTrait},
    testing::both,
};

use super::{icon::testing::png, *};
use crate::{
    Outcome,
    areas::{projects::CreateProject, services::CreateService},
    run,
    testing::Team,
    undo,
};

async fn app(cx: &Cx, team: &Team) -> String {
    let project = done(run(cx, &team.owner, CreateProject::new(&team.id, "Shop")).await).0.id;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let new = CreateService::new(environment.id, ServiceKind::App, "shop");
    done(run(cx, &team.owner, new).await).0.id
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        _ => panic!("it waits for approval"),
    }
}

fn note(id: &str, text: &str) -> SetNote {
    SetNote { service_id: id.to_owned(), text: Some(text.to_owned()) }
}

fn picture(side: u32) -> String {
    format!("data:image/png;base64,{}", BASE64_STANDARD.encode(png(side, side, 0)))
}

fn icon(id: &str, picture: Option<String>) -> SetIcon {
    SetIcon { service_id: id.to_owned(), picture }
}

#[tokio::test]
async fn a_note_is_saved_as_it_was_written_and_undo_brings_the_old_one_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = app(&cx, &team).await;
        let read = async || note_of(cx.db.read(), &id).await.unwrap();
        assert_eq!(read().await, None);
        assert!(run(&cx, &team.member, note(&id, "Mine")).await.is_err());

        let html = "Ask <b>Dana</b> first.\n\n<script>alert(1)</script>";
        run(&cx, &team.admin, note(&id, html)).await.unwrap();
        assert_eq!(read().await.as_deref(), Some(html), "it is text, so nothing in it is changed");
        let (_, event) = done(run(&cx, &team.admin, note(&id, "  Second\r\n\tline \n")).await);
        assert_eq!(read().await.as_deref(), Some("Second\n\tline"));
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(read().await.as_deref(), Some(html));

        let (_, event) = done(run(&cx, &team.admin, note(&id, " \n ")).await);
        assert_eq!(read().await, None);
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(read().await.as_deref(), Some(html));
        run(&cx, &team.admin, SetNote { service_id: id.clone(), text: None }).await.unwrap();
        assert_eq!(settings_of(&cx, &id).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_note_has_a_limit_and_no_hidden_characters() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = app(&cx, &team).await;
        // Characters, and not bytes.
        run(&cx, &team.owner, note(&id, &"ü".repeat(MOST_CHARACTERS))).await.unwrap();
        for wrong in ["a".repeat(MOST_CHARACTERS + 1), "a\0b".into(), "a\x1b[2Jb".into()] {
            let error = run(&cx, &team.owner, note(&id, &wrong)).await.err().unwrap();
            assert_eq!(error.code(), "invalid");
        }
    })
    .await;
}

#[tokio::test]
async fn an_icon_is_saved_replaced_and_undone_and_the_history_does_not_show_the_file() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = app(&cx, &team).await;
        let read = async || icon_of(cx.db.read(), &id).await.unwrap().map(|icon| icon.bytes);
        assert!(run(&cx, &team.member, icon(&id, Some(picture(8)))).await.is_err());
        run(&cx, &team.admin, icon(&id, Some(picture(8)))).await.unwrap();
        assert_eq!(read().await, Some(png(8, 8, 0)));
        let first = icon_versions(cx.db.read()).await.unwrap()[&id].clone();

        let (_, event) = done(run(&cx, &team.admin, icon(&id, Some(picture(16)))).await);
        assert_eq!(read().await, Some(png(16, 16, 0)));
        assert_ne!(icon_versions(cx.db.read()).await.unwrap()[&id], first);
        let row = audit_events::Entity::find_by_id(&event).one(cx.db.read()).await.unwrap();
        let row = row.unwrap();
        let shown = format!("{:?} {:?}", row.before, row.after);
        assert!(shown.contains("image/png") && !shown.contains("base64"), "{shown}");

        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(read().await, Some(png(8, 8, 0)));
        let (_, event) = done(run(&cx, &team.admin, icon(&id, None)).await);
        assert_eq!(read().await, None);
        assert!(icon_versions(cx.db.read()).await.unwrap().is_empty());
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(read().await, Some(png(8, 8, 0)));
    })
    .await;
}

async fn settings_of(cx: &Cx, id: &str) -> u64 {
    let rows = settings::Entity::find().filter(settings::Column::Key.ends_with(format!(":{id}")));
    rows.count(cx.db.read()).await.unwrap()
}

/// Another program's row must never make the lists of all apps fail.
#[tokio::test]
async fn a_broken_row_is_no_icon() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = app(&cx, &team).await;
        let tx = cx.db.begin_write().await.unwrap();
        settings::Entity::insert(settings::ActiveModel {
            id: Set("set_broken".into()),
            key: Set(format!("icon:{id}")),
            value: Set(Some(Json(json!("data:text/html;base64,PGI+")))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(icon_of(cx.db.read(), &id).await.unwrap().is_none());
    })
    .await;
}
