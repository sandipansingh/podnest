//! Databases whose data is not in their volume, because their image keeps it in another folder than
//! their version does. They were started by an older Podnest, and their next container would be empty.
//!
//! `engine` finds them and leaves them as they are. Here it is only written down and told once.

use std::collections::HashMap;

use podnest_core::{Clock, Error, OrInternal, Result, new_id};
use podnest_db::{
    Db,
    entities::{services, settings},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use podnest_integrations::notifications::{Fact, Level, Notice};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::areas::{notifications, services::Found};

/// With the ID of the service, so that `purge` removes it too.
const KEY: &str = "database_misplaced:";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Misplaced {
    /// The main version of its image, which is the one of the data. Empty if the image does not say
    /// it.
    pub version: Option<String>,
}

impl Misplaced {
    /// What a person should do, for a message.
    fn advice(&self) -> String {
        let new = match &self.version {
            Some(version) => format!("with version {version} and the same image"),
            None => "with the version of its data, and an image that is made from the official one"
                .to_owned(),
        };
        let why = match &self.version {
            Some(_) => {
                "Its data is not in its volume, because its image keeps it in another folder than \
                 the version that is set. Nothing is lost yet, and Podnest leaves it as it is. But \
                 a new container would be empty"
            }
            None => {
                "Podnest cannot tell whether its data is in its volume, because its image does not \
                 say enough about it. Nothing is lost yet, and Podnest leaves it as it is. But a \
                 new container could be empty"
            }
        };
        format!(
            "{why}, so Podnest refuses changes to it. Please move the data:\n\
             1. Make a backup of it now.\n\
             2. Create a new database {new}, and restore the backup into it.\n\
             3. Connect your apps to the new database, and delete this one when they work.\n\
             Until then, do not go back to preview 7 of Podnest or an older one. They would replace \
             the container, and the data could be lost."
        )
    }
}

/// By the service's ID.
pub async fn misplaced(
    db: &impl ConnectionTrait,
    services: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, Misplaced>> {
    let keys = services.into_iter().map(|id| format!("{KEY}{id}"));
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    let mut found = HashMap::new();
    for row in rows {
        let (Some(id), Some(value)) = (row.key.strip_prefix(KEY), row.value) else { continue };
        found.insert(id.to_owned(), serde_json::from_value(value.0).internal()?);
    }
    Ok(found)
}

/// Only for `engine`, which looked at the container. The team hears of it once. `None` if the data is
/// where it belongs, or the database is gone.
pub async fn note_misplaced(
    db: &Db,
    clock: &dyn Clock,
    service_id: &str,
    now: Option<&Misplaced>,
) -> Result<()> {
    // Looking first keeps an idle server from taking the write lock.
    if misplaced(db.read(), [service_id]).await?.get(service_id) == now {
        return Ok(());
    }
    let tx = db.begin_write().await?;
    let known = misplaced(&*tx, [service_id]).await?.contains_key(service_id);
    let key = format!("{KEY}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&*tx).await?;
    if let Some(now) = now {
        // Deleted in the meantime.
        let found = match Found::find_active(&*tx, service_id).await {
            Err(Error::NotFound { .. }) => return Ok(()),
            found => found?,
        };
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(json!(now)))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await?;
        if !known {
            let notice = notice(&found.service, &found.place.project.name, now, clock.now_ms());
            let team_id = &found.place.project.team_id;
            notifications::send_about(&tx, clock, team_id, Some(service_id), &notice).await?;
        }
    }
    tx.commit().await
}

fn notice(service: &services::Model, project: &str, now: &Misplaced, at_ms: i64) -> Notice {
    Notice {
        // Whoever hears about backups must hear this, and it needs one.
        event: "backup.data_at_risk".to_owned(),
        level: Level::Warning,
        title: format!("Move the data of {}", service.name),
        text: now.advice(),
        facts: vec![Fact { name: "Project".into(), value: project.to_owned() }],
        url: None,
        at_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_only_what_is_known() {
        let known = Misplaced { version: Some("17".into()) }.advice();
        assert!(known.contains("is not in its volume") && known.contains("version 17"), "{known}");
        let unknown = Misplaced { version: None }.advice();
        assert!(unknown.contains("cannot tell whether its data is in its volume"), "{unknown}");
        for text in [known, unknown] {
            assert!(text.contains("1. Make a backup") && text.contains("preview 7"), "{text}");
        }
    }
}
