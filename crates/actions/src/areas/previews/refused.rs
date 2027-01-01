//! Which pull requests have no preview of their newest commit, and why. Without it, only the log of
//! the server would say so.

use podnest_core::{OrInternal, Result};
use podnest_db::{WriteTx, sea_orm::ConnectionTrait};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Pull,
    actions::short,
    state::{read, write},
};
use crate::Cx;

/// With the ID of a service. Holds a list of [`Refused`], the newest first.
pub(super) const REFUSED: &str = "previews_refused:";

/// Strangers can open many pull requests.
const MOST: usize = 10;
/// A message that one was closed can get lost, so nothing stays for ever.
const KEPT_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    /// Empty for a branch that a person asked for.
    pub pull_request: Option<u64>,
    #[serde(default)]
    pub branch: Option<String>,
    /// Written by the author, who may be a stranger. Empty for a branch.
    pub title: String,
    pub reason: String,
    pub at: i64,
}

pub async fn refused(cx: &Cx, db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<Refused>> {
    let value = read(db, &format!("{REFUSED}{service_id}")).await?;
    let mut all: Vec<Refused> =
        value.map(serde_json::from_value).transpose().internal()?.unwrap_or_default();
    all.retain(|one| cx.clock.now_ms() - one.at < KEPT_MS);
    Ok(all)
}

/// Notes why a pull request got nothing, or with no `reason` that there is nothing to say any more.
pub(super) async fn note(
    cx: &Cx,
    service_id: &str,
    pull: &Pull,
    reason: Option<String>,
) -> Result<()> {
    put(cx, service_id, Some(pull.number), None, short(&pull.title), reason).await
}

/// The same for a branch that a person asked for. Only `engine` calls it.
pub async fn note_branch(
    cx: &Cx,
    service_id: &str,
    branch: &str,
    reason: Option<String>,
) -> Result<()> {
    put(cx, service_id, None, Some(branch.to_owned()), String::new(), reason).await
}

async fn put(
    cx: &Cx,
    service_id: &str,
    pull_request: Option<u64>,
    branch: Option<String>,
    title: String,
    reason: Option<String>,
) -> Result<()> {
    let same = |one: &Refused| one.pull_request == pull_request && one.branch == branch;
    // Nearly always there is nothing to change.
    if reason.is_none() && !refused(cx, cx.db.read(), service_id).await?.iter().any(same) {
        return Ok(());
    }
    let tx = cx.db.begin_write().await?;
    let mut all = refused(cx, &*tx, service_id).await?;
    all.retain(|one| !same(one));
    if let Some(reason) = reason {
        all.insert(0, Refused { pull_request, branch, title, reason, at: cx.clock.now_ms() });
        all.truncate(MOST);
    }
    save(&tx, service_id, &all).await?;
    tx.commit().await
}

pub(super) async fn forget_all(tx: &WriteTx, service_id: &str) -> Result<()> {
    save(tx, service_id, &[]).await
}

async fn save(tx: &WriteTx, service_id: &str, all: &[Refused]) -> Result<()> {
    let value = (!all.is_empty()).then(|| json!(all));
    write(tx, &format!("{REFUSED}{service_id}"), value).await
}
