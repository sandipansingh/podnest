//! Finds sites, disks and servers in trouble, and tells the team. `check` runs once a minute.
//!
//! Nothing is kept in memory between two checks. What has to be remembered is in the database: the
//! last answers of a site in `uptime_checks`, and what the team already knows in `alerts`.
//!
//! Lost servers and full disks are always looked for. Sites are only asked while the setting
//! `monitoring` is `{ "enabled": true }`.

mod disks;
pub mod notify;
mod servers;
mod sites;
mod trouble;

use std::sync::Arc;

use async_trait::async_trait;
use podnest_core::{Clock, Result};
use podnest_db::{Db, entities::servers::Entity as Servers, sea_orm::EntityTrait};

use crate::{host::Host, routes::Tls};

/// Finds the Docker of a server.
#[async_trait]
pub trait Hosts: Send + Sync {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>>;
}

/// What a check needs.
pub struct Watch<'a> {
    pub db: &'a Db,
    pub clock: &'a dyn Clock,
    pub hosts: &'a dyn Hosts,
    /// How the sites of this install are reached.
    pub tls: Tls,
    /// Such as `apps.example.com`. Apps without an own domain are asked at `<slug>.<apps domain>`.
    pub apps_domain: Option<String>,
}

/// Looks at everything once. A part that fails does not keep the others from being checked.
pub async fn check(watch: &Watch<'_>) -> Result<()> {
    let all = Servers::find().all(watch.db.read()).await?;
    let lost = servers::check(watch, &all).await;
    let full = disks::check(watch, &all).await;
    let down = sites::check(watch, &all).await;
    lost.and(full).and(down)
}
