use std::collections::BTreeMap;

use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Ends with the ID of the service, so emptying the bin removes it.
const KEY: &str = "spread_state:";

/// How a copy was when `engine` last looked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It gets visitors.
    Running,
    /// Its server does not answer. It gets visitors again when it is back.
    Away,
    /// It gets no visitors, and `problem` says why.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyState {
    pub state: State,
    /// For a person.
    pub problem: Option<String>,
    /// The version that this is about.
    pub deploy_id: String,
    pub seen_at: i64,
}

/// By the ID of the server. One that `engine` has not looked at yet is not there.
pub async fn states(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<BTreeMap<String, CopyState>> {
    let key = settings::Column::Key.eq(format!("{KEY}{service_id}"));
    let row = settings::Entity::find().filter(key).one(db).await?;
    let value = row.and_then(|row| row.value);
    value.map_or(Ok(BTreeMap::new()), |value| serde_json::from_value(value.0).internal())
}

/// Only for `engine`.
pub async fn save_states(
    tx: &WriteTx,
    service_id: &str,
    states: &BTreeMap<String, CopyState>,
) -> Result<()> {
    let key = format!("{KEY}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    if !states.is_empty() {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(json!(states)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}
