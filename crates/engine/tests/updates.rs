use std::path::Path;

use podnest_actions::{Actor, Cx, areas::system::UpdatePodnest, run, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    entities::{audit_events, jobs, settings},
    kinds::JobState,
    sea_orm::{ActiveValue::Set, EntityTrait, PaginatorTrait},
    testing::both,
    values::Json,
};
use podnest_engine::updates::Updates;
use serde_json::json;

const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

fn request(folder: &Path) -> Option<String> {
    std::fs::read_to_string(folder.join("update-request")).ok()
}

/// What the server does with a request.
fn answer(folder: &Path, state: &str, tried: &str) {
    std::fs::remove_file(folder.join("update-request")).unwrap();
    let status =
        json!({ "state": state, "version": "0.1.0", "tried": tried, "message": "", "at": 1 });
    std::fs::write(folder.join("update-status.json"), status.to_string()).unwrap();
}

async fn switch_on_automatic(cx: &Cx) {
    let tx = cx.db.begin_write().await.unwrap();
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set("updates.automatic".to_owned()),
        value: Set(Some(Json(json!(true)))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_update_that_somebody_started_is_passed_to_the_server() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path().join("engine.sock"));
        updates.look().await.unwrap();
        assert_eq!(request(folder.path()), None);

        run(&cx, &team.owner, UpdatePodnest {}).await.unwrap();
        updates.look().await.unwrap();
        assert_eq!(request(folder.path()).as_deref(), Some("latest\n"));
        // Done before the server stops engine, so it does not run again afterwards.
        let job = jobs::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!((job.state, job.error), (JobState::Done, None));
        let left: Vec<_> = std::fs::read_dir(folder.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    })
    .await;
}

#[tokio::test]
async fn a_request_that_cannot_be_written_fails_with_a_reason() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let updates = Updates::new(cx.clone(), "/nowhere/engine.sock".into());
        run(&cx, &team.owner, UpdatePodnest {}).await.unwrap();
        updates.look().await.unwrap();
        let job = jobs::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(job.error.unwrap().contains("podnest-admin update"));
    })
    .await;
}

#[tokio::test]
async fn automatic_updates_ask_once_a_day_and_only_when_switched_on() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path().join("engine.sock"));
        updates.look().await.unwrap();
        team.clock.advance(DAY);
        updates.look().await.unwrap();
        assert_eq!(request(folder.path()), None);

        switch_on_automatic(&cx).await;
        team.clock.advance(DAY);
        updates.look().await.unwrap();
        assert_eq!(request(folder.path()).as_deref(), Some("latest\n"));
        let record = audit_events::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(record.actor_id.as_deref(), Some("automatic updates"));

        // A failed download is tried again, but not before the next day.
        answer(folder.path(), "failed", "");
        team.clock.advance(DAY / 2);
        updates.look().await.unwrap();
        assert_eq!(request(folder.path()), None);
        team.clock.advance(DAY);
        updates.look().await.unwrap();
        assert!(request(folder.path()).is_some());
    })
    .await;
}

#[tokio::test]
async fn a_version_that_did_not_start_ends_automatic_updates() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path().join("engine.sock"));
        switch_on_automatic(&cx).await;
        updates.look().await.unwrap();
        answer(folder.path(), "failed", "0.2.0");
        for _ in 0..3 {
            team.clock.advance(DAY * 2);
            updates.look().await.unwrap();
        }
        assert_eq!(request(folder.path()), None);
        assert_eq!(jobs::Entity::find().count(db.read()).await.unwrap(), 1);

        // Until a person's own update works.
        run(&cx, &Actor::person(&team.owner.id, None), UpdatePodnest {}).await.unwrap();
        updates.look().await.unwrap();
        answer(folder.path(), "done", "0.2.1");
        team.clock.advance(DAY * 2);
        updates.look().await.unwrap();
        assert!(request(folder.path()).is_some());
    })
    .await;
}
