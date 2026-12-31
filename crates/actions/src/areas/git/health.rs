//! Whether a connection to a Git host works. Nobody changes this, Podnest only sees it. So it is
//! not an action and leaves nothing in the history.

use std::collections::BTreeMap;

use podnest_core::{Error, Result, ids::new_id};
use podnest_db::{
    entities::{connections, settings},
    sea_orm::{
        ActiveValue::Set,
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::{Expr, OnConflict},
    },
    values::Json,
};
use serde_json::json;

use crate::Cx;

/// The row in `settings` with this and the ID of a connection holds the time of its last message.
const KEY: &str = "git_message:";

/// A busy host sends many messages, and each write waits for the others.
const EXACT_TO_MS: i64 = 10_000;

/// When each of these connections last got a message, by its ID.
pub async fn last_messages(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = &str>,
) -> Result<BTreeMap<String, i64>> {
    let keys = ids.into_iter().map(|id| format!("{KEY}{id}"));
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    let time = |row: settings::Model| {
        Some((row.key.strip_prefix(KEY)?.to_owned(), row.value?.0.as_i64()?))
    };
    Ok(rows.into_iter().filter_map(time).collect())
}

/// Call this after a message of the host was signed right.
pub async fn heard(cx: &Cx, connection: &connections::Model) -> Result<()> {
    let (id, now) = (&*connection.id, cx.clock.now_ms());
    let last = last_messages(cx.db.read(), [id]).await?.remove(id);
    if last.is_none_or(|last| now - last >= EXACT_TO_MS) {
        let tx = cx.db.begin_write().await?;
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(format!("{KEY}{id}")),
            value: Set(Some(Json(json!(now)))),
            value_sealed: Set(None),
        })
        .on_conflict(
            OnConflict::column(settings::Column::Key)
                .update_column(settings::Column::Value)
                .to_owned(),
        )
        .exec_without_returning(&*tx)
        .await?;
        tx.commit().await?;
    }
    save(cx, connection, "ok").await
}

/// Call this with the answer to a question that every working connection may ask.
pub async fn answered<T>(
    cx: &Cx,
    connection: &connections::Model,
    answer: &Result<T>,
) -> Result<()> {
    match answer {
        Ok(_) => save(cx, connection, "ok").await,
        Err(Error::Invalid { .. }) => save(cx, connection, "failing").await,
        // The host may only be away for a while.
        Err(_) => Ok(()),
    }
}

async fn save(cx: &Cx, connection: &connections::Model, status: &str) -> Result<()> {
    if connection.status == status {
        return Ok(());
    }
    let tx = cx.db.begin_write().await?;
    connections::Entity::update_many()
        .col_expr(connections::Column::Status, Expr::value(status))
        .filter(connections::Column::Id.eq(&connection.id))
        // Somebody may have entered another token meanwhile, about which this says nothing.
        .filter(connections::Column::SettingsSealed.eq(connection.settings_sealed.clone()))
        .exec(&*tx)
        .await?;
    tx.commit().await
}
