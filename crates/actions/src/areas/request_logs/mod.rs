//! Request logs and visitor counts of an app, off until somebody switches them on.

mod skips;

use std::collections::HashSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::ServiceKind,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{gate::APPLY, services::Found},
    register_action,
};

pub use skips::{SetVisitorSkips, Skips, all_with_skips, skips, skips_of};

/// How long single requests stay.
pub const KEEP_REQUESTS_DAYS: i64 = 7;
/// And how many of one app. The oldest go first.
pub const KEEP_REQUESTS: u64 = 100_000;
/// How long the numbers of each day stay.
pub const KEEP_COUNTS_DAYS: i64 = 90;

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What `visitor_counts.kind` can be. The first four have no name.
pub const REQUESTS: &str = "requests";
/// Requests that the app answered with 500 or more.
pub const ERRORS: &str = "errors";
/// Pages that a person opened.
pub const VIEWS: &str = "views";
pub const VISITORS: &str = "visitors";
pub const PAGE: &str = "page";
pub const REFERRER: &str = "referrer";
pub const BROWSER: &str = "browser";
pub const COUNTRY: &str = "country";

/// Each app whose log is on has a row in `settings` with this and the ID of the service.
const KEY: &str = "request_logs:";

pub async fn is_on(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    Ok(row.one(db).await?.is_some())
}

/// The IDs of all services whose log is on.
pub async fn all_on(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned())).collect())
}

/// The row that says it is on. Its ID tells since when.
pub fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

/// Forgets the settings of a service that was deleted for good, so there is nobody to ask or to tell.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    skips::save(tx, service_id, &Skips::default()).await?;
    save(tx, service_id, false).await
}

async fn save(tx: &WriteTx, service_id: &str, on: bool) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(key(service_id)))
        .exec(&**tx)
        .await?;
    if on {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key(service_id)),
            value: Set(Some(Json(json!(true)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct LogState {
    pub on: bool,
}

/// Switches the request log of an app on or off. What was saved stays until it is too old.
#[derive(Serialize, Deserialize)]
pub struct SetRequestLogs {
    pub service_id: String,
    pub on: bool,
}

register_action!(SetRequestLogs);

#[async_trait]
impl Action for SetRequestLogs {
    const NAME: &'static str = "request_logs.set";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = LogState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind != ServiceKind::App {
            return Err(Error::conflict("Only apps have a request log."));
        }
        Ok(Change {
            before: json!({ "request_logs": is_on(&**tx, &service.id).await? }),
            after: json!({ "request_logs": self.on }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(LogState, Undo)> {
        let before = is_on(&**tx, &self.service_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": before }),
            expects: json!({ "request_logs": self.on }),
        };
        if before != self.on {
            save(tx, &self.service_id, self.on).await?;
            let job = NewJob {
                kind: JobKind::Update,
                payload: json!({ "handler": APPLY, "service_id": self.service_id }),
                server_id: LOCAL_SERVER.to_owned(),
                group_key: None,
                run_at_ms: cx.clock.now_ms(),
            };
            enqueue(tx, job).await?;
        }
        Ok((LogState { on: self.on }, undo))
    }
}

#[cfg(test)]
mod tests;
