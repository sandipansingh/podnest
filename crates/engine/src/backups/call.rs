//! Calls the address of a plan after a good backup, for a service that tells people when no call
//! comes. See `podnest_actions::areas::backups::call_url`.

use std::time::Duration;

use podnest_actions::{areas::backups as area, instance_team};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{backup_stores, backups},
    sea_orm::EntityTrait,
};
use podnest_integrations::network::Reach;
use reqwest::{Client, redirect::Policy};
use tokio::time::sleep;

use super::Backups;

/// A missing call wakes somebody up, so one lost connection must not cause it.
const TRIES: u32 = 3;
const PAUSE: Duration = Duration::from_secs(2);
const PATIENCE: Duration = Duration::from_secs(10);

impl Backups<'_> {
    /// Errors say nothing about the address.
    pub(super) async fn call_outside(&self, row: &backups::Model) -> Result<()> {
        let cx = &self.engine.cx;
        let db = cx.db.read();
        let Some(plan_id) = &row.plan_id else { return Ok(()) };
        let Some(url) = area::call_url(db, &cx.secrets, plan_id).await? else { return Ok(()) };
        let store = backup_stores::Entity::find_by_id(&row.store_id);
        let first = instance_team(db).await?;
        let first_team = store.one(db).await?.is_some_and(|store| store.team_id == first);
        let url = area::parse_call_url(&url, first_team)?;
        let client = Client::builder()
            .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
            .timeout(PATIENCE)
            // Following one could lead into this network.
            .redirect(Policy::none());
        let client = Reach::new(first_team).guard(client).build().internal()?;
        let mut error = String::new();
        for again in 0..TRIES {
            if again > 0 {
                sleep(PAUSE).await;
            }
            match client.get(url.clone()).send().await {
                Ok(answer) if answer.status().is_success() => return Ok(()),
                Ok(answer) => error = format!("it answered with {}", answer.status()),
                Err(failed) => error = failed.without_url().to_string(),
            }
        }
        Err(Error::conflict(error))
    }
}
