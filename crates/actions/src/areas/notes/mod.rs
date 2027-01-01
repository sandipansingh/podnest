//! What people write down about an app: a short note, and a picture of its own. Neither changes
//! how it runs. Everybody who may see the app sees both.

mod icon;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::Found, register_action};

pub use icon::Icon;

pub const MOST_CHARACTERS: usize = 2000;

/// Each app with a note or an icon has a row in `settings` with one of these and the ID of the
/// service. `purge` removes both, because they end in the ID.
const NOTE: &str = "note:";
const ICON: &str = "icon:";

pub async fn note_of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<String>> {
    Ok(get(db, NOTE, service_id).await?.and_then(|value| value.as_str().map(str::to_owned)))
}

pub async fn icon_of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Icon>> {
    let value = get(db, ICON, service_id).await?;
    Ok(value.and_then(|value| Icon::parse(value.as_str()?).ok()))
}

/// The apps with an icon, by the ID of the service, each with a word that changes whenever its icon
/// does. For lists, so it does not read the pictures.
pub async fn icon_versions(db: &impl ConnectionTrait) -> Result<HashMap<String, String>> {
    let rows: Vec<(String, String)> = settings::Entity::find()
        .select_only()
        .columns([settings::Column::Key, settings::Column::Id])
        .filter(settings::Column::Key.starts_with(ICON))
        .into_tuple()
        .all(db)
        .await?;
    let one = |(key, id): (String, String)| Some((key.strip_prefix(ICON)?.to_owned(), id));
    Ok(rows.into_iter().filter_map(one).collect())
}

/// Only for actions that make a copy of a service.
pub async fn copy(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    for place in [NOTE, ICON] {
        if let Some(value) = get(&**tx, place, from).await? {
            put(tx, place, to, Some(value)).await?;
        }
    }
    Ok(())
}

async fn get(db: &impl ConnectionTrait, place: &str, id: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    Ok(row.one(db).await?.and_then(|row| row.value).map(|value| value.0))
}

/// Always a new row, because `icon_versions` uses its ID.
async fn put(tx: &WriteTx, place: &str, id: &str, value: Option<Value>) -> Result<()> {
    let key = format!("{place}{id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    if let Some(value) = value {
        let row = settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(value))),
            ..Default::default()
        };
        settings::Entity::insert(row).exec_without_returning(&**tx).await?;
    }
    Ok(())
}

/// Writes the note of an app, or takes it away.
#[derive(Serialize, Deserialize)]
pub struct SetNote {
    pub service_id: String,
    /// Empty takes it away.
    pub text: Option<String>,
}

register_action!(SetNote);

#[async_trait]
impl Action for SetNote {
    const NAME: &'static str = "notes.set";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = note_of(&**tx, &self.service_id).await?;
        let after = self.checked()?;
        Ok(Change {
            before: json!({ "note": before }),
            after: json!({ "note": after }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = note_of(&**tx, &self.service_id).await?;
        let after = self.checked()?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "text": before }),
            expects: json!({ "note": after }),
        };
        put(tx, NOTE, &self.service_id, after.map(Value::from)).await?;
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

impl SetNote {
    /// The text as it is saved. It stays plain text: whoever shows it must never read it as HTML.
    fn checked(&self) -> Result<Option<String>> {
        let text = self.text.as_deref().unwrap_or_default().replace("\r\n", "\n");
        let text = text.trim();
        if text.chars().count() > MOST_CHARACTERS {
            let message = format!("The note can have at most {MOST_CHARACTERS} characters.");
            return Err(Error::invalid("text", message));
        }
        // A terminal that shows the note would follow some of these.
        if text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return Err(Error::invalid("text", "The note has a character that nobody can see."));
        }
        Ok((!text.is_empty()).then(|| text.to_owned()))
    }
}

/// Gives an app a picture of its own, or takes it away.
#[derive(Serialize, Deserialize)]
pub struct SetIcon {
    pub service_id: String,
    /// `data:image/png;base64,…`. Empty takes it away.
    pub picture: Option<String>,
}

register_action!(SetIcon);

#[async_trait]
impl Action for SetIcon {
    const NAME: &'static str = "icons.set";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = icon_of(&**tx, &self.service_id).await?;
        let after = self.picture.as_deref().map(Icon::parse).transpose()?;
        Ok(Change {
            before: describe(before.as_ref()),
            after: describe(after.as_ref()),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = get(&**tx, ICON, &self.service_id).await?;
        // One that is broken is not worth bringing back.
        let before =
            before.filter(|value| value.as_str().is_some_and(|text| Icon::parse(text).is_ok()));
        let after = self.picture.as_deref().map(Icon::parse).transpose()?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "picture": before }),
            expects: describe(after.as_ref()),
        };
        put(tx, ICON, &self.service_id, self.picture.clone().map(Value::from)).await?;
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

fn describe(icon: Option<&Icon>) -> Value {
    json!({ "icon": icon.map(Icon::describe) })
}
