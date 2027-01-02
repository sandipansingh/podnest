use std::collections::{BTreeMap, BTreeSet};

use podnest_core::{OrInternal, Result};
use podnest_db::entities::services;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// `services.settings` of a one-click service. What runs is in its versions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TemplateSettings {
    /// The slug of its template.
    pub template: String,
    /// Env vars that a person changed. Updates keep them.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub own: BTreeSet<String>,
    /// The connections to registries whose images it may use, by their IDs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub registries: Vec<String>,
    /// How much memory each container gets at least, if a person chose it. A higher limit in the
    /// template stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    /// The domains that it uses in its links and sign-ins in place of an address from Podnest, by the
    /// env var that holds them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub main_addresses: BTreeMap<String, String>,
    /// There from right before the data is copied until the update has ended, so a crash in between
    /// is noticed. While it is there and not `over`, only the update may start the service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateMark>,
    /// A person stopped it. `compose.stop` and `compose.restart` write these three.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restarted_at: Option<i64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub parts_restarted_at: BTreeMap<String, i64>,
    /// What the whole version may use, for the limits of a team. `count_version` writes these two.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_memory_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_cpu_milli: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMark {
    /// The deploy that is started.
    pub deploy_id: String,
    /// The version of the template it has.
    pub version: String,
    /// The volumes that are copied. All others belong to the new version alone.
    pub volumes: Vec<String>,
    /// All copies are whole, and the new version may have started. Before that the data is
    /// untouched, so nothing is put back.
    #[serde(default)]
    pub copied: bool,
    /// The update has ended, and only the copies are still to be removed.
    #[serde(default)]
    pub over: bool,
}

impl TemplateSettings {
    /// An update has the data in its hands, or was interrupted while it had.
    pub fn is_updating(&self) -> bool {
        self.update.as_ref().is_some_and(|mark| !mark.over)
    }

    pub fn of(service: &services::Model) -> Result<Self> {
        serde_json::from_value(service.settings.0.clone()).internal()
    }

    pub fn to_json(&self) -> Value {
        json!(self)
    }
}
