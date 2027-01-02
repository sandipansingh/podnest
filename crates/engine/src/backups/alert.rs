//! Tells the team when a planned backup fails, once, and when the next one of this plan worked again. Somebody
//! who starts a backup by hand sees for themselves how it ends.

use podnest_actions::areas::backups::Thing;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{alerts, backup_plans, backup_stores, backups},
    kinds::AlertState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use podnest_integrations::notifications::{Level, Notice};

use super::Backups;
use crate::monitoring::trouble::tell;

const RULE: &str = "backup.failed";

/// Each plan has an alert of its own: a good backup in one place says nothing about another place.
/// The name of a database inside a project stands in the middle, because the dashboard shows it.
fn rule(part: Option<&str>, plan_id: &str) -> String {
    format!("{RULE}:{}:{plan_id}", part.unwrap_or_default())
}

impl Backups<'_> {
    /// `failed` is the reason. It must be fit for people to read.
    pub(super) async fn tell(&self, row: &backups::Model, failed: Option<&str>) -> Result<()> {
        let cx = &self.engine.cx;
        let Some(plan_id) = &row.plan_id else { return Ok(()) };
        let rule = rule(row.part.as_deref(), plan_id);
        let thing =
            match Thing::find_saved(cx.db.read(), row.service_id.as_deref(), row.part.as_deref())
                .await
            {
                Err(Error::NotFound { .. }) => return Ok(()),
                thing => thing?,
            };
        let tx = cx.db.begin_write().await?;
        let known = alerts::Entity::find()
            .filter(alerts::Column::Rule.eq(&rule))
            .filter(alerts::Column::State.eq(AlertState::Open))
            .filter(alerts::Column::TeamId.eq(thing.team_id()));
        let known = match &row.service_id {
            Some(id) => known.filter(alerts::Column::ServiceId.eq(id)),
            None => known.filter(alerts::Column::ServiceId.is_null()),
        };
        let known = known.one(&*tx).await?;
        let store = backup_stores::Entity::find_by_id(&row.store_id).one(&*tx).await?;
        let store = store.map_or_else(|| "its place".to_owned(), |store| store.name);
        let (name, now) = (thing.name(), cx.clock.now_ms());
        let (event, level, title, text) = match (failed, known) {
            (Some(_), Some(_)) | (None, None) => return Ok(()),
            (Some(reason), None) => {
                alerts::Entity::insert(alerts::ActiveModel {
                    id: Set(new_id("alr")),
                    team_id: Set(thing.team_id().to_owned()),
                    service_id: Set(row.service_id.clone()),
                    server_id: Set(None),
                    rule: Set(rule),
                    state: Set(AlertState::Open),
                    opened_at: Set(now),
                    closed_at: Set(None),
                })
                .exec_without_returning(&*tx)
                .await?;
                let title = format!("The backup of {name} failed");
                let text = format!(
                    "It was to be kept in {store}. {reason} Older backups are kept. You hear again \
                     when one works."
                );
                (RULE, Level::Error, title, text)
            }
            (None, Some(alert)) => {
                let mut alert = alert.into_active_model();
                alert.state = Set(AlertState::Closed);
                alert.closed_at = Set(Some(now));
                alert.update(&*tx).await?;
                let title = format!("The backup of {name} works again");
                ("backup.recovered", Level::Success, title, format!("A new backup is in {store}."))
            }
        };
        let notice = Notice {
            event: event.to_owned(),
            level,
            title,
            text,
            facts: Vec::new(),
            url: None,
            at_ms: now,
        };
        let dashboard = self.engine.config.dashboard_domain.as_deref();
        let about = (row.service_id.as_deref(), None);
        tell(&tx, &*cx.clock, dashboard, thing.team_id(), about, &notice).await?;
        tx.commit().await
    }

    /// Closes the alerts that no good backup will close: their plan is gone or switched off, or they
    /// are from before an alert named its plan. The team is not told, because nothing works again.
    pub(super) async fn forget_alerts(&self, tx: &WriteTx) -> Result<()> {
        let open = alerts::Entity::find()
            .filter(alerts::Column::Rule.starts_with(RULE))
            .filter(alerts::Column::State.eq(AlertState::Open))
            .all(&**tx)
            .await?;
        if open.is_empty() {
            return Ok(());
        }
        let on = backup_plans::Entity::find().filter(backup_plans::Column::Enabled.eq(true));
        let on: Vec<_> = on.all(&**tx).await?.into_iter().map(|plan| plan.id).collect();
        for alert in open {
            let plan = alert.rule.rsplit(':').next().unwrap_or_default();
            if !on.iter().any(|id| id == plan) {
                let mut alert = alert.into_active_model();
                alert.state = Set(AlertState::Closed);
                alert.closed_at = Set(Some(self.engine.cx.clock.now_ms()));
                alert.update(&**tx).await?;
            }
        }
        Ok(())
    }
}
