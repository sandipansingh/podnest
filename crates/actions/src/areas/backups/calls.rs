//! The address that a plan calls after each good backup. A service such as healthchecks.io waits for
//! the call, and tells somebody when it does not come, also when this whole server is gone.
//!
//! Whoever knows the address can pretend that the backups work, so it is kept like a password.

use std::collections::HashSet;

use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::sea_query::OnConflict,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Sealed,
};
use podnest_integrations::network::Reach;
use url::Url;

use crate::instance_team;

const FIELD: &str = "call_url";

pub(super) fn key(plan_id: &str) -> String {
    format!("backups.call:{plan_id}")
}

/// Checks what a person typed. A name that leads to a private network is only found out later.
pub(super) async fn check(db: &impl ConnectionTrait, url: &Secret, team_id: &str) -> Result<()> {
    let first_team = instance_team(db).await? == team_id;
    parse(url, first_team).map(drop)
}

/// For one that is saved, right before it is called.
pub fn parse(url: &Secret, first_team: bool) -> Result<Url> {
    let wrong = |text: &str| Error::invalid(FIELD, text.to_owned());
    let url = Url::parse(url.expose().trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or_else(|| wrong("Use a full address that starts with https:// or http://."))?;
    Reach::new(first_team)
        .check_url(&url)
        .map_err(|_| wrong("Podnest may not connect to this address."))?;
    Ok(url)
}

/// As it is saved for one plan.
pub(super) async fn saved(db: &impl ConnectionTrait, plan_id: &str) -> Result<Option<Sealed>> {
    let key = settings::Column::Key.eq(key(plan_id));
    Ok(settings::Entity::find().filter(key).one(db).await?.and_then(|row| row.value_sealed))
}

/// The plans that call an address.
pub async fn plans_that_call(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let start = key("");
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(&start));
    let rows = rows.all(db).await?.into_iter();
    Ok(rows.filter_map(|row| row.key.strip_prefix(&start).map(str::to_owned)).collect())
}

/// What a plan calls after each good backup.
pub async fn call_url(
    db: &impl ConnectionTrait,
    secrets: &SecretBox,
    plan_id: &str,
) -> Result<Option<Secret>> {
    let Some(sealed) = saved(db, plan_id).await? else { return Ok(None) };
    let plain = secrets.open(sealed.as_str(), &key(plan_id))?;
    Ok(Some(String::from_utf8(plain).internal()?.into()))
}

pub(super) fn seal(secrets: &SecretBox, plan_id: &str, url: &Secret) -> Result<Sealed> {
    Ok(secrets.seal(url.expose().trim().as_bytes(), &key(plan_id))?.into())
}

pub(super) async fn save(tx: &WriteTx, plan_id: &str, sealed: Option<Sealed>) -> Result<()> {
    let key = key(plan_id);
    let Some(sealed) = sealed else {
        let old = settings::Entity::delete_many().filter(settings::Column::Key.eq(key));
        old.exec(&**tx).await?;
        return Ok(());
    };
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value_sealed: Set(Some(sealed)),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key)
            .update_column(settings::Column::ValueSealed)
            .to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}
