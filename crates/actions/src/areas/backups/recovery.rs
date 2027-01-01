//! Whether the owner could get everything back if the server is lost.

use async_trait::async_trait;
use podnest_core::{Clock, Error, OrInternal, Result, SystemClock, new_id};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backup_stores, backups, settings},
    kinds::{BackupState, StoreKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{is_own, team_target};
use crate::{Action, Change, Cx, Risk, Target, Undo, instance_team, mark, register_action};

const SETTING: &str = "backups.recovery_file";

/// Remembers which place the newest recovery file leads to. The file itself is never saved.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecoveryFileMade {
    store_id: String,
    /// Changes when the settings of the place change, because the file holds them.
    settings_mark: String,
}

impl RecoveryFileMade {
    pub fn of(store: &backup_stores::Model) -> Self {
        Self { store_id: store.id.clone(), settings_mark: mark(&store.settings_sealed) }
    }
}

register_action!(RecoveryFileMade);

#[async_trait]
impl Action for RecoveryFileMade {
    const NAME: &'static str = "backups.recovery_file";
    const PERMISSION: &'static str = "settings.update";
    /// Whoever could say this by mistake would switch off a warning that matters.
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(team_target(&instance_team(&**tx).await?, "recovery file", &self.store_id))
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change { after: json!({ "for": self.store_id }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let value = json!({
            "store_id": self.store_id,
            "settings_mark": self.settings_mark,
            "made_at": cx.clock.now_ms(),
        });
        save(tx, SETTING, value).await?;
        let reason = "A recovery file that was printed cannot be taken back.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}

/// The backup whose data a service got last.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Held {
    pub backup_id: String,
    pub at: i64,
}

fn held_key(service_id: &str) -> String {
    format!("backups.held:{service_id}")
}

/// Remembers which data a service holds after a restore. Without it, the newest backup would be the
/// copy from right before, with just the data that somebody did not want any more.
pub async fn hold_data(tx: &WriteTx, service_id: &str, backup_id: &str) -> Result<()> {
    // The time that new IDs have too, because it is compared with those of backups.
    let held = Held { backup_id: backup_id.to_owned(), at: SystemClock.now_ms() };
    save(tx, &held_key(service_id), json!(held)).await
}

pub async fn held_data(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Held>> {
    let key = settings::Column::Key.eq(held_key(service_id));
    let saved = settings::Entity::find().filter(key).one(db).await?;
    let Some(Json(held)) = saved.and_then(|row| row.value) else { return Ok(None) };
    serde_json::from_value(held).map(Some).internal()
}

/// The same for all services, with their IDs.
pub async fn all_held_data(db: &impl ConnectionTrait) -> Result<Vec<(String, Held)>> {
    let start = held_key("");
    let saved = settings::Entity::find().filter(settings::Column::Key.starts_with(&start));
    let held = saved.all(db).await?.into_iter().filter_map(|row| {
        let (id, Json(held)) = (row.key.strip_prefix(&start)?.to_owned(), row.value?);
        Some(serde_json::from_value(held).map(|held| (id, held)).internal())
    });
    held.collect()
}

pub(super) async fn forget_data(tx: &WriteTx, service_ids: &[String]) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.is_in(service_ids.iter().map(|id| held_key(id))))
        .exec(&**tx)
        .await?;
    Ok(())
}

pub(super) async fn save(tx: &WriteTx, key: &str, value: serde_json::Value) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key.to_owned()),
        value: Set(Some(Json(value))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// What is still missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// No backup of Podnest itself is in a place outside the server, or no plan makes new ones.
    NoBackup,
    NoFile,
    /// The place has changed since the file was made.
    OldFile,
    Ready {
        made_at: i64,
    },
}

pub async fn recovery(db: &impl ConnectionTrait) -> Result<Recovery> {
    let plans = backup_plans::Entity::find()
        .filter(backup_plans::Column::ServiceId.is_null())
        .filter(backup_plans::Column::Enabled.eq(true))
        .all(db)
        .await?;
    // A plan alone brings nothing back.
    let made = backups::Entity::find()
        .filter(backups::Column::State.eq(BackupState::Done))
        .filter(backups::Column::ServiceId.is_null())
        .filter(backups::Column::StoreId.is_in(plans.into_iter().map(|plan| plan.store_id)))
        .all(db)
        .await?;
    let places = backup_stores::Entity::find()
        .filter(
            backup_stores::Column::Id
                .is_in(made.into_iter().filter(is_own).map(|row| row.store_id)),
        )
        .filter(backup_stores::Column::Kind.ne(StoreKind::Local))
        .all(db)
        .await?;
    if places.is_empty() {
        return Ok(Recovery::NoBackup);
    }
    let saved = settings::Entity::find().filter(settings::Column::Key.eq(SETTING)).one(db).await?;
    let Some(Json(saved)) = saved.and_then(|row| row.value) else { return Ok(Recovery::NoFile) };
    let file: RecoveryFileMade = serde_json::from_value(saved.clone())
        .map_err(|error| Error::Internal(anyhow::Error::from(error)))?;
    let fits = |place: &backup_stores::Model| {
        place.id == file.store_id && mark(&place.settings_sealed) == file.settings_mark
    };
    if !places.iter().any(fits) {
        return Ok(Recovery::OldFile);
    }
    Ok(Recovery::Ready { made_at: saved["made_at"].as_i64().unwrap_or_default() })
}
