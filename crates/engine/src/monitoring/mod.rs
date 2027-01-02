//! Finds sites, disks and servers in trouble, and tells the team. `check` runs once a minute, and
//! so does `Meter::measure`, which saves what apps and servers use, and compares it with what there
//! is.
//!
//! `check` keeps nothing in memory. What has to be remembered is in the database: the last answers
//! of a site in `uptime_checks`, and what the team already knows in `alerts`.
//!
//! `space::check` measures the disk space of the apps for which a person asked for it.
//!
//! Lost servers and full disks are always looked for. Sites are only asked, and usage is only
//! measured, while the setting `monitoring.enabled` is `true`.

mod disks;
mod limits;
pub mod notify;
mod servers;
mod sites;
pub mod space;
pub(crate) mod trouble;
mod usage;
mod work;

use std::sync::Arc;

use async_trait::async_trait;
use podnest_actions::areas::system::OwnDomains;
use podnest_core::{Clock, Error, Result};
use podnest_db::{
    Db,
    entities::{servers::Entity as Servers, settings},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

pub(crate) use disks::{ROOM_PERCENT, used_percent};
pub(crate) use servers::answers;
pub use usage::Meter;

use crate::{Engine, domains::own::OwnName, host::Host, routes::Tls};

/// Finds the Docker of a server.
#[async_trait]
pub trait Hosts: Send + Sync {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>>;

    /// Whether these names for Podnest itself lead to its server.
    async fn own_names(&self, _names: &OwnDomains) -> Result<Vec<OwnName>> {
        Err(Error::conflict("Podnest cannot look at domains here."))
    }

    /// All of engine, for what needs more than Docker. Empty until it has started, and in tests that
    /// only have servers.
    fn engine(&self) -> Option<Arc<Engine>> {
        None
    }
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
    /// For the links in messages.
    pub dashboard_domain: Option<String>,
}

impl Watch<'_> {
    fn dashboard(&self) -> Option<&str> {
        self.dashboard_domain.as_deref()
    }
}

/// Looks at everything once. A part that fails does not keep the others from being checked.
pub async fn check(watch: &Watch<'_>) -> Result<()> {
    let all = Servers::find().all(watch.db.read()).await?;
    let lost = servers::check(watch, &all).await;
    let full = disks::check(watch, &all).await;
    let down = sites::check(watch, &all).await;
    lost.and(full).and(down)
}

/// Whether the setting `monitoring.enabled` is on.
async fn is_on(watch: &Watch<'_>) -> Result<bool> {
    let setting = settings::Entity::find()
        .filter(settings::Column::Key.eq("monitoring.enabled"))
        .one(watch.db.read())
        .await?;
    Ok(setting.and_then(|setting| setting.value).is_some_and(|value| value.0 == true))
}
