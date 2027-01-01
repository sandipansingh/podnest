//! Apps whose most visited pages are opened before a new version goes live. Off until somebody
//! switches it on for an app.
//!
//! `podnest_engine::visited_pages` opens them. Which ones comes from the visitor counts, so the
//! request log of the app has to be on too.

use std::{cmp::Reverse, collections::BTreeMap};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::{services, settings, visitor_counts},
    kinds::ServiceKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{
        request_logs::{self, DAY_MS, PAGE},
        services::{Found, Reach},
    },
    register_action,
};

/// How many pages are opened at most.
pub const MOST_PAGES: usize = 20;
/// Views of the last `DAYS` days. A page with fewer is left out.
pub const LEAST_VIEWS: i64 = 5;
pub const DAYS: i64 = 7;
/// How many pages a person can leave out, and how long each may be.
const MOST_SKIPPED: usize = 50;
const LONGEST: usize = 200;

/// A page with one of these in its address may change something when it is opened. Too much is left
/// out rather than too little.
const CHANGES: [&str; 15] = [
    "logout",
    "logoff",
    "signout",
    "signoff",
    "delete",
    "remove",
    "destroy",
    "unsubscribe",
    "cancel",
    "reset",
    "revoke",
    "deactivate",
    "disable",
    "confirm",
    "approve",
];

/// Each app that has a choice has a row in `settings` with this and the ID of the service.
const KEY: &str = "visited_pages:";

/// What a person chose for an app.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitedPages {
    pub on: bool,
    /// Pages that are never opened, with everything below them.
    #[serde(default)]
    pub skip: Vec<String>,
}

pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<VisitedPages> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    let value = row.one(db).await?.and_then(|row| row.value);
    value.map_or(Ok(VisitedPages::default()), |value| serde_json::from_value(value.0).internal())
}

/// The IDs of all services that have a choice.
pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned())).collect())
}

/// Why it does nothing for an app.
pub fn blocker(service: &services::Model) -> Option<&'static str> {
    (Reach::of(service) != Reach::Public)
        .then_some("It has no address on the internet, so nobody visits a page of it.")
}

/// A page and how often people opened it in the last days.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visited {
    /// As in the request log, so not percent-encoded and without what comes after the `?`.
    pub path: String,
    pub views: i64,
}

/// The pages that are opened before a new version goes live, the most visited first.
pub async fn most_visited(
    db: &Db,
    service_id: &str,
    skip: &[String],
    now_ms: i64,
) -> Result<Vec<Visited>> {
    let today = now_ms.div_euclid(DAY_MS);
    let rows: Vec<(String, i64)> = visitor_counts::Entity::find()
        .select_only()
        .columns([visitor_counts::Column::Name, visitor_counts::Column::Count])
        .filter(visitor_counts::Column::ServiceId.eq(service_id))
        .filter(visitor_counts::Column::Kind.eq(PAGE))
        .filter(visitor_counts::Column::Day.between(today - DAYS + 1, today))
        .into_tuple()
        .all(db.usage())
        .await?;
    let mut views: BTreeMap<String, i64> = BTreeMap::new();
    for (path, count) in rows {
        *views.entry(path).or_default() += count;
    }
    let fits = |(path, views): &(String, i64)| *views >= LEAST_VIEWS && may_open(path, skip);
    let mut all: Vec<_> = views.into_iter().filter(fits).collect();
    all.sort_by_key(|(_, views)| Reverse(*views));
    all.truncate(MOST_PAGES);
    Ok(all.into_iter().map(|(path, views)| Visited { path, views }).collect())
}

fn may_open(path: &str, skip: &[String]) -> bool {
    let path = path.to_lowercase();
    // `*` stands for a part that looked like a token, or for pages that were too many.
    if !path.starts_with('/')
        || path.contains('*')
        || path.len() > 1000
        || is_at(&path, "/.podnest")
    {
        return false;
    }
    // `log-out` and `log_out` too.
    let plain: String = path.chars().filter(|letter| letter.is_alphanumeric()).collect();
    !CHANGES.iter().any(|word| plain.contains(word))
        && !skip.iter().any(|skipped| is_at(&path, &skipped.to_lowercase()))
}

/// Whether a page is this one or below it. `/` is only the first page.
fn is_at(path: &str, top: &str) -> bool {
    if top == "/" {
        return path == "/";
    }
    let rest = path.strip_prefix(top.trim_end_matches('/'));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

/// Takes away the choice for a service that was deleted for good, so there is nobody to ask or to
/// tell.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    save(tx, service_id, &VisitedPages::default()).await
}

async fn save(tx: &WriteTx, service_id: &str, new: &VisitedPages) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(key(service_id)))
        .exec(&**tx)
        .await?;
    if *new != VisitedPages::default() {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key(service_id)),
            value: Set(Some(Json(serde_json::to_value(new).internal()?))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Lets Podnest open the most visited pages of an app before a new version goes live, or stops
/// that.
#[derive(Serialize, Deserialize)]
pub struct SetVisitedPages {
    pub service_id: String,
    pub on: bool,
    pub skip: Vec<String>,
}

register_action!(SetVisitedPages);

impl SetVisitedPages {
    fn wanted(&self) -> Result<VisitedPages> {
        if self.skip.len() > MOST_SKIPPED {
            return Err(Error::invalid("skip", format!("At most {MOST_SKIPPED} pages.")));
        }
        let mut skip: Vec<String> = Vec::new();
        for path in self.skip.iter().map(|path| path.trim()).filter(|path| !path.is_empty()) {
            let fits = path.starts_with('/')
                && path.len() <= LONGEST
                && !path.contains(|letter: char| letter.is_control() || "?#*".contains(letter));
            if !fits {
                let message = "Each page has to start with /, such as /account. Leave out what \
                               comes after a ?, and use no *.";
                return Err(Error::invalid("skip", message));
            }
            if !skip.iter().any(|known| known == path) {
                skip.push(path.to_owned());
            }
        }
        Ok(VisitedPages { on: self.on, skip })
    }
}

#[async_trait]
impl Action for SetVisitedPages {
    const NAME: &'static str = "visited_pages.set";
    const PERMISSION: &'static str = "services.update";
    // On: opening a page can change something. Off: it takes away a protection.
    const RISK: Risk = Risk::Risky;
    type Output = VisitedPages;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind != ServiceKind::App {
            return Err(Error::not_found("app"));
        }
        let (before, after) = (of(&**tx, &service.id).await?, self.wanted()?);
        let mut warnings = Vec::new();
        if after.on && !before.on {
            if let Some(why) = blocker(&service) {
                return Err(Error::conflict(why));
            }
            warnings.push(
                "The new version uses the same data as the live one. If one of your pages changes \
                 something when it is opened, name it below, so that Podnest leaves it out."
                    .to_owned(),
            );
            if !request_logs::is_on(&**tx, &service.id).await? {
                warnings.push(
                    "The request log of this app is off, so Podnest does not know its most visited \
                     pages yet. Switch it on under Visitors."
                        .to_owned(),
                );
            }
        }
        Ok(Change { before: json!(before), after: json!(after), warnings })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(VisitedPages, Undo)> {
        let (before, after) = (of(&**tx, &self.service_id).await?, self.wanted()?);
        if before != after {
            save(tx, &self.service_id, &after).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "service_id": self.service_id, "on": before.on, "skip": before.skip,
            }),
            expects: json!(after),
        };
        Ok((after, undo))
    }
}

#[cfg(test)]
mod tests;
