//! Showing an undo before it happens, and taking back changes to one's own account.

use async_trait::async_trait;
use podnest_actions::{
    Action, Actor, Change, Cx, Outcome, Risk, Target, Undo,
    areas::projects::{CreateProject, DeleteProject, RenameProject},
    preview_undo, register_action, run,
    testing::Team,
    undo,
};
use podnest_core::{Error, Result};
use podnest_db::{
    Db, WriteTx,
    entities::*,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, PaginatorTrait},
    testing::both,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Changes one's own name, the way an area would do it. An account belongs to no team.
#[derive(Serialize, Deserialize)]
struct NameMe {
    id: String,
    name: String,
}

register_action!(NameMe);

impl NameMe {
    async fn user(&self, tx: &WriteTx) -> Result<users::Model> {
        let user = users::Entity::find_by_id(&self.id).one(&**tx).await?;
        user.ok_or_else(|| Error::not_found("user"))
    }
}

#[async_trait]
impl Action for NameMe {
    const NAME: &'static str = "test.name_me";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Safe;
    type Output = ();

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(Target {
            team_id: String::new(),
            project_id: None,
            environment_id: None,
            kind: "user",
            id: Some(self.id.clone()),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = json!({ "name": self.user(tx).await?.name });
        Ok(Change { before, after: json!({ "name": self.name }), warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let user = self.user(tx).await?;
        let args = json!({ "id": self.id, "name": user.name });
        let mut user = user.into_active_model();
        user.name = Set(self.name.clone());
        user.update(&**tx).await?;
        let expects = json!({ "name": self.name });
        Ok(((), Undo::Run { action: Self::NAME, args, expects }))
    }
}

fn event<T>(outcome: Outcome<T>) -> String {
    match outcome {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// A project that was renamed from "a" to "b": its ID and the record of the change.
async fn renamed(cx: &Cx, team: &Team) -> (String, String) {
    let made = run(cx, &team.owner, CreateProject::new(&team.id, "a")).await.unwrap();
    let Outcome::Done { value, .. } = made else { panic!("it waits for approval") };
    let event = event(rename(cx, team, &value.id, "b").await);
    (value.id, event)
}

async fn rename(cx: &Cx, team: &Team, id: &str, name: &str) -> Outcome<podnest_actions::Ref> {
    run(cx, &team.owner, RenameProject { id: id.into(), name: name.into() }).await.unwrap()
}

async fn name_of(db: &Db, id: &str) -> String {
    projects::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap().name
}

async fn records(db: &Db) -> u64 {
    audit_events::Entity::find().count(db.read()).await.unwrap()
}

async fn code(cx: &Cx, actor: &Actor, event: &str) -> (&'static str, &'static str) {
    let shown = preview_undo(cx, actor, event).await.err().unwrap().code();
    let done = undo(cx, actor, event).await.err().unwrap().code();
    (shown, done)
}

#[tokio::test]
async fn a_shown_undo_changes_nothing() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (id, event) = renamed(&cx, &team).await;
        let before = records(&db).await;

        let change = preview_undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!((&change.before["name"], &change.after["name"]), (&json!("b"), &json!("a")));
        let error = preview_undo(&cx, &team.member, &event).await.err().unwrap();
        assert_eq!(error.code(), "forbidden");
        assert_eq!(name_of(&db, &id).await, "b");
        assert_eq!(records(&db).await, before);

        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(name_of(&db, &id).await, "a");
        assert_eq!(code(&cx, &team.owner, &event).await, ("conflict", "conflict"));
    })
    .await;
}

#[tokio::test]
async fn a_shown_undo_is_refused_for_the_same_reasons() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let (id, event) = renamed(&cx, &team).await;
        assert_eq!(code(&cx, &other.owner, &event).await, ("not_found", "not_found"));
        assert_eq!(code(&cx, &team.owner, "aud_none").await, ("not_found", "not_found"));
        rename(&cx, &team, &id, "c").await;
        assert_eq!(code(&cx, &team.owner, &event).await, ("conflict", "conflict"));
        assert_eq!(name_of(&db, &id).await, "c");
    })
    .await;
}

/// Taking something out of the bin is an undo of its deletion.
#[tokio::test]
async fn restoring_needs_the_permission() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (id, _) = renamed(&cx, &team).await;
        let deleted = run(&cx, &team.owner, DeleteProject { id: id.clone() }).await.unwrap();
        let event = event(deleted);
        assert_eq!(code(&cx, &team.member, &event).await, ("forbidden", "forbidden"));
        let row = projects::Entity::find_by_id(&id).one(db.read()).await.unwrap().unwrap();
        assert!(row.deleted_at.is_some());
        undo(&cx, &team.owner, &event).await.unwrap();
        let row = projects::Entity::find_by_id(&id).one(db.read()).await.unwrap().unwrap();
        assert!(row.deleted_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn only_the_person_takes_back_a_change_to_their_account() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let change = NameMe { id: team.owner.id.clone(), name: "New".into() };
        let event = event(run(&cx, &team.owner, change).await.unwrap());
        let row = audit_events::Entity::find_by_id(&event).one(db.read()).await.unwrap().unwrap();
        assert_eq!(row.team_id, None);

        // Not a colleague, and not a key of the same person.
        for actor in [&team.admin, &team.member, &team.key] {
            assert_eq!(code(&cx, actor, &event).await, ("not_found", "not_found"));
        }
        // Nor something else that happens to have the same ID.
        let same_id = Actor { id: team.owner.id.clone(), ..team.key.clone() };
        assert_eq!(code(&cx, &same_id, &event).await, ("not_found", "not_found"));

        preview_undo(&cx, &team.owner, &event).await.unwrap();
        undo(&cx, &team.owner, &event).await.unwrap();
        let user = users::Entity::find_by_id(&team.owner.id).one(db.read()).await;
        assert_eq!(user.unwrap().unwrap().name, "role_owner");
    })
    .await;
}
