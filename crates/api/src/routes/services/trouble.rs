//! What keeps a live version from answering. The deploys do not say it, because they went well.

use std::collections::{HashMap, HashSet};

use podnest_actions::areas::servers::OFFLINE;
use podnest_core::Result;
use podnest_db::{
    entities::{alerts, deploys, servers, service_servers, services},
    kinds::AlertState,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect},
};

/// `engine` opens this alert, and closes it when the app runs well again.
const CRASHING: &str = "app.crashing";
/// `engine` closes it only after 5 quiet minutes, and looks once a minute. So for that long an alert
/// from before a new version says nothing about that version.
const NEW_VERSION_MS: i64 = 6 * 60_000;

/// The IDs of services with a problem.
#[derive(Debug, Default)]
pub struct Trouble {
    crashing: HashSet<String>,
    lost: HashSet<String>,
}

impl Trouble {
    pub async fn load(
        db: &impl ConnectionTrait,
        all: &[&services::Model],
        now_ms: i64,
    ) -> Result<Self> {
        let ids = || all.iter().map(|service| &*service.id);
        let crashing = alerts::Entity::find()
            .select_only()
            .column(alerts::Column::ServiceId)
            .column(alerts::Column::OpenedAt)
            .filter(alerts::Column::Rule.eq(CRASHING))
            .filter(alerts::Column::State.eq(AlertState::Open))
            .filter(alerts::Column::ServiceId.is_in(ids()))
            .into_tuple::<(Option<String>, i64)>()
            .all(db)
            .await?;
        let mut crashing: HashMap<String, i64> =
            crashing.into_iter().filter_map(|(id, opened_at)| Some((id?, opened_at))).collect();
        if !crashing.is_empty() {
            let live = all.iter().filter(|service| crashing.contains_key(&service.id));
            let new = deploys::Entity::find()
                .select_only()
                .column(deploys::Column::ServiceId)
                .column(deploys::Column::LiveAt)
                .filter(
                    deploys::Column::Id
                        .is_in(live.filter_map(|service| service.live_deploy_id.as_deref())),
                )
                .filter(deploys::Column::LiveAt.gt(now_ms - NEW_VERSION_MS))
                .into_tuple::<(String, i64)>()
                .all(db)
                .await?;
            for (id, live_at) in new {
                if crashing.get(&id).is_some_and(|opened_at| *opened_at < live_at) {
                    crashing.remove(&id);
                }
            }
        }
        let crashing = crashing.into_keys().collect();

        let offline: HashSet<String> = servers::Entity::find()
            .select_only()
            .column(servers::Column::Id)
            .filter(servers::Column::Status.eq(OFFLINE))
            .into_tuple()
            .all(db)
            .await?
            .into_iter()
            .collect();
        let mut lost: HashSet<&str> = all
            .iter()
            .filter(|service| offline.contains(&service.server_id))
            .map(|service| &*service.id)
            .collect();
        if !lost.is_empty() {
            // An app on several servers still answers on the others.
            let copies = service_servers::Entity::find()
                .filter(service_servers::Column::ServiceId.is_in(lost.iter().copied()))
                .all(db)
                .await?;
            for copy in copies {
                if !offline.contains(&copy.server_id) {
                    lost.remove(&*copy.service_id);
                }
            }
        }
        let lost = lost.into_iter().map(str::to_owned).collect();
        Ok(Self { crashing, lost })
    }

    pub fn is_crashing(&self, service: &services::Model) -> bool {
        self.crashing.contains(&service.id)
    }

    pub fn is_lost(&self, service: &services::Model) -> bool {
        self.lost.contains(&service.id)
    }
}
