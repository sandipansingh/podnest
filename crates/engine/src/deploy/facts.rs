//! What an app and its build can know about their own deploy, as env vars.

use std::collections::BTreeMap;

use podnest_actions::areas::{deploys::DeployEnv, services::Found};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, domains},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};

use crate::Engine;

/// Where visitors find the app, with `https://`.
pub(crate) const URL: &str = "PODNEST_URL";
pub(crate) const COMMIT: &str = "PODNEST_COMMIT";
/// Or the tag.
pub(crate) const BRANCH: &str = "PODNEST_BRANCH";

/// Those that are known, and that the person did not set to something else. None of them is secret.
pub(crate) async fn of(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    env: &DeployEnv,
) -> Result<BTreeMap<String, String>> {
    let known = [
        (URL, address(engine, found).await?.map(|host| format!("https://{host}"))),
        (COMMIT, row.commit_sha.clone()),
        (BRANCH, row.branch.clone()),
    ];
    Ok(known
        .into_iter()
        .filter(|(name, _)| !env.contains_key(*name))
        .filter_map(|(name, value)| Some((name.to_owned(), value?)))
        .collect())
}

/// The app's oldest own domain, or else the address that every app has.
async fn address(engine: &Engine, found: &Found) -> Result<Option<String>> {
    let own = domains::Entity::find()
        .filter(domains::Column::ServiceId.eq(&found.service.id))
        // The other states wait for the person to prove that the domain is theirs.
        .filter(domains::Column::Status.eq("active"))
        .filter(domains::Column::RedirectTo.is_null())
        .filter(domains::Column::Path.eq("/"))
        .order_by_asc(domains::Column::Id)
        .one(engine.cx.db.read())
        .await?;
    let every = engine.config.apps_domain.as_ref();
    Ok(own
        .map(|domain| domain.host)
        .or_else(|| every.map(|domain| format!("{}.{domain}", found.service.slug))))
}
