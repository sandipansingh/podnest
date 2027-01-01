//! What a new app of a team gets if nobody says how much it may use. Off until somebody sets it.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{settings, teams},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::team_target;
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::AppSettings, register_action,
};

/// A team that set them has a row in `settings` with this and its ID.
const KEY: &str = "app_defaults:";

/// Empty means the usual one: 512 MB, and no limit for the processor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AppDefaults {
    pub memory_mb: Option<u64>,
    /// 1000 is one processor core.
    pub cpu_milli: Option<u64>,
}

impl AppDefaults {
    pub async fn of(db: &impl ConnectionTrait, team_id: &str) -> Result<Self> {
        let row = settings::Entity::find().filter(settings::Column::Key.eq(key(team_id)));
        let Some(row) = row.one(db).await? else { return Ok(Self::default()) };
        serde_json::from_value(row.value.unwrap_or_default().0).internal()
    }

    /// Those that are set, as settings of an app.
    pub fn settings(&self) -> impl Iterator<Item = (&'static str, Value)> {
        [("memory_mb", self.memory_mb), ("cpu_milli", self.cpu_milli)]
            .into_iter()
            .filter_map(|(name, value)| Some((name, json!(value?))))
    }

    /// An app may have only some amounts, so a default has to be one of them.
    fn check(&self) -> Result<()> {
        AppSettings::read(&self.settings().collect()).map(|_| ())
    }
}

fn key(team_id: &str) -> String {
    format!("{KEY}{team_id}")
}

/// Call it when the team is deleted.
pub(super) async fn forget(tx: &WriteTx, team_id: &str) -> Result<()> {
    let row = settings::Column::Key.eq(key(team_id));
    settings::Entity::delete_many().filter(row).exec(&**tx).await?;
    Ok(())
}

/// Replaces both. Apps that are there already stay as they are.
#[derive(Serialize, Deserialize)]
pub struct SetAppDefaults {
    pub team_id: String,
    pub defaults: AppDefaults,
}

register_action!(SetAppDefaults);

#[async_trait]
impl Action for SetAppDefaults {
    const NAME: &'static str = "teams.set_app_defaults";
    const PERMISSION: &'static str = "limits.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(team_target(&self.team_id, "team", &self.team_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if teams::Entity::find_by_id(&self.team_id).one(&**tx).await?.is_none() {
            return Err(Error::not_found("team"));
        }
        self.defaults.check()?;
        let before = json!(AppDefaults::of(&**tx, &self.team_id).await?);
        Ok(Change { before, after: json!(self.defaults), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = AppDefaults::of(&**tx, &self.team_id).await?;
        forget(tx, &self.team_id).await?;
        if self.defaults != AppDefaults::default() {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(key(&self.team_id)),
                value: Set(Some(Json(json!(self.defaults)))),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        let back = Self { team_id: self.team_id.clone(), defaults: before };
        let undo = super::undo_with(Self::NAME, &back, json!(self.defaults))?;
        Ok((Ref { id: self.team_id.clone() }, undo))
    }
}

#[cfg(test)]
mod tests {
    use podnest_db::{
        entities::{environments, services},
        kinds::ServiceKind,
        testing::both,
    };

    use super::*;
    use crate::{
        Actor, Outcome,
        areas::{projects::CreateProject, services::CreateService, teams::DeleteTeam},
        run,
        testing::Team,
        undo,
    };

    async fn done<A: Action<Output = Ref>>(cx: &Cx, actor: &Actor, action: A) -> (String, String) {
        match run(cx, actor, action).await.unwrap() {
            Outcome::Done { value, audit_event_id, .. } => (value.id, audit_event_id),
            Outcome::Waiting { .. } => panic!("it waits for approval"),
        }
    }

    #[tokio::test]
    async fn a_new_app_gets_what_its_team_set() {
        both(|db| async move {
            let (cx, team) = Team::new(db.clone()).await;
            let (project_id, _) =
                done(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await;
            let inside = environments::Column::ProjectId.eq(project_id);
            let environment = environments::Entity::find().filter(inside).one(db.read()).await;
            let environment_id = environment.unwrap().unwrap().id;
            let app = async |settings: Value| {
                let mut new = CreateService::new(&environment_id, ServiceKind::App, "app");
                new.settings = serde_json::from_value(settings).unwrap();
                done(&cx, &team.owner, new).await.0
            };
            let saved = async |id: &str| {
                let row = services::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap();
                row.settings.0
            };
            let set = |memory_mb, cpu_milli| SetAppDefaults {
                team_id: team.id.clone(),
                defaults: AppDefaults { memory_mb, cpu_milli },
            };
            let before = app(json!({})).await;
            let (_, event) = done(&cx, &team.owner, set(Some(1024), Some(500))).await;
            assert_eq!(saved(&before).await, json!({}), "an older app stays as it is");
            let both = json!({ "memory_mb": 1024, "cpu_milli": 500 });
            assert_eq!(saved(&app(json!({})).await).await, both);
            // What somebody says for the app itself counts, also that it has no limit.
            let own = json!({ "memory_mb": 256, "cpu_milli": null });
            assert_eq!(saved(&app(own).await).await, json!({ "memory_mb": 256 }));
            let usual = json!({ "memory_mb": 512 });
            assert_eq!(
                saved(&app(usual).await).await,
                json!({ "memory_mb": 512, "cpu_milli": 500 })
            );

            // A team sees and changes only its own, and needs the right to change limits.
            let other = Team::add(&cx, "other").await;
            assert_eq!(
                AppDefaults::of(db.read(), &other.id).await.unwrap(),
                AppDefaults::default()
            );
            for (actor, code) in [(&team.admin, "forbidden"), (&other.owner, "not_found")] {
                let error = run(&cx, actor, set(None, None)).await.unwrap_err();
                assert_eq!(error.code(), code);
            }
            assert_eq!(
                run(&cx, &team.owner, set(Some(1), None)).await.unwrap_err().code(),
                "invalid"
            );
            undo(&cx, &team.owner, &event).await.unwrap();
            assert_eq!(saved(&app(json!({})).await).await, json!({}));

            let theirs = AppDefaults { memory_mb: Some(64), cpu_milli: None };
            let theirs = SetAppDefaults { team_id: other.id.clone(), defaults: theirs };
            done(&cx, &other.owner, theirs).await;
            done(&cx, &other.owner, DeleteTeam { id: other.id.clone() }).await;
            assert_eq!(
                AppDefaults::of(db.read(), &other.id).await.unwrap(),
                AppDefaults::default()
            );
        })
        .await;
    }

    #[test]
    fn only_what_is_set_counts() {
        let some = AppDefaults { memory_mb: Some(1024), cpu_milli: None };
        assert_eq!(some.settings().collect::<Vec<_>>(), [("memory_mb", json!(1024))]);
        assert!(some.check().is_ok() && AppDefaults::default().check().is_ok());
        assert!(AppDefaults { memory_mb: Some(1), cpu_milli: None }.check().is_err());
        assert!(AppDefaults { memory_mb: None, cpu_milli: Some(1) }.check().is_err());
    }
}
