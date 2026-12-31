//! How many copies of an app run now, if a person lets that follow how busy it is. The lowest and the
//! highest number are `copies` and `most_copies` in the app's settings, and `engine` chooses between
//! them.

use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::services::{copies, most_copies};

/// Ends with the ID of the service, so emptying the bin removes it.
const KEY: &str = "autoscale:";

/// What `engine` chose last.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub copies: u16,
    pub at_ms: i64,
    /// Why there are not more, for a person.
    pub problem: Option<String>,
}

/// `None` if it never had to choose.
pub async fn choice(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Choice>> {
    let key = settings::Column::Key.eq(format!("{KEY}{service_id}"));
    let row = settings::Entity::find().filter(key).one(db).await?;
    let value = row.and_then(|row| row.value);
    value.map(|value| serde_json::from_value(value.0)).transpose().internal()
}

/// How many copies a version with these settings should have now. A new version goes on with as many
/// as the one before.
pub async fn copies_now(
    db: &impl ConnectionTrait,
    service_id: &str,
    settings: &Value,
) -> Result<u16> {
    let (least, most) = (copies(settings), most_copies(settings));
    if least == most {
        return Ok(least);
    }
    Ok(choice(db, service_id).await?.map_or(least, |choice| choice.copies.clamp(least, most)))
}

/// Only for `engine`.
pub async fn choose(tx: &WriteTx, service_id: &str, choice: &Choice) -> Result<()> {
    let key = format!("{KEY}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(json!(choice)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use podnest_db::testing::both;

    use super::*;
    use crate::testing::Team;

    #[tokio::test]
    async fn a_version_gets_as_many_as_its_settings_allow() {
        both(|db| async move {
            let (cx, _team) = Team::new(db).await;
            let now =
                async |settings: Value| copies_now(cx.db.read(), "svc_1", &settings).await.unwrap();
            assert_eq!(now(json!({ "copies": 2, "most_copies": 6 })).await, 2);
            for copies in [9, 4] {
                let tx = cx.db.begin_write().await.unwrap();
                let choice = Choice { copies, ..Default::default() };
                choose(&tx, "svc_1", &choice).await.unwrap();
                tx.commit().await.unwrap();
            }
            assert_eq!(now(json!({ "copies": 2, "most_copies": 6 })).await, 4);
            assert_eq!(now(json!({ "most_copies": 3 })).await, 3);
            assert_eq!(now(json!({ "copies": 5, "most_copies": 6 })).await, 5);
            // It is off now, or the version is older.
            assert_eq!(now(json!({ "copies": 2 })).await, 2);
            assert_eq!(now(json!({})).await, 1);
        })
        .await;
    }
}
