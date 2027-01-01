//! Tells the team when a planned backup fails, once, and when the next one worked again. Somebody
//! who starts a backup by hand sees for themselves how it ends.

use podnest_actions::areas::backups::Thing;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    entities::{alerts, backups},
    kinds::AlertState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use podnest_integrations::notifications::{Level, Notice};

use super::Backups;
use crate::monitoring::trouble::tell;

const RULE: &str = "backup.failed";

/// Each database inside a project has an alert of its own.
fn rule(part: Option<&str>) -> String {
    part.map_or_else(|| RULE.to_owned(), |part| format!("{RULE}:{part}"))
}

impl Backups<'_> {
    /// `failed` is the reason. It must be fit for people to read.
    pub(super) async fn tell(&self, row: &backups::Model, failed: Option<&str>) -> Result<()> {
        let cx = &self.engine.cx;
        if failed.is_some() && row.plan_id.is_none() {
            return Ok(());
        }
        let thing =
            match Thing::find_saved(cx.db.read(), row.service_id.as_deref(), row.part.as_deref())
                .await
            {
                Err(Error::NotFound { .. }) => return Ok(()),
                thing => thing?,
            };
        let tx = cx.db.begin_write().await?;
        let known = alerts::Entity::find()
            .filter(alerts::Column::Rule.eq(rule(row.part.as_deref())))
            .filter(alerts::Column::State.eq(AlertState::Open))
            .filter(alerts::Column::TeamId.eq(thing.team_id()));
        let known = match &row.service_id {
            Some(id) => known.filter(alerts::Column::ServiceId.eq(id)),
            None => known.filter(alerts::Column::ServiceId.is_null()),
        };
        let known = known.one(&*tx).await?;
        let (name, now) = (thing.name(), cx.clock.now_ms());
        let (event, level, title, text) = match (failed, known) {
            (Some(_), Some(_)) | (None, None) => return Ok(()),
            (Some(reason), None) => {
                alerts::Entity::insert(alerts::ActiveModel {
                    id: Set(new_id("alr")),
                    team_id: Set(thing.team_id().to_owned()),
                    service_id: Set(row.service_id.clone()),
                    server_id: Set(None),
                    rule: Set(rule(row.part.as_deref())),
                    state: Set(AlertState::Open),
                    opened_at: Set(now),
                    closed_at: Set(None),
                })
                .exec_without_returning(&*tx)
                .await?;
                let title = format!("The backup of {name} failed");
                let text =
                    format!("{reason} Older backups are kept. You hear again when one works.");
                (RULE, Level::Error, title, text)
            }
            (None, Some(alert)) => {
                let mut alert = alert.into_active_model();
                alert.state = Set(AlertState::Closed);
                alert.closed_at = Set(Some(now));
                alert.update(&*tx).await?;
                let title = format!("The backup of {name} works again");
                ("backup.recovered", Level::Success, title, "A new backup was made.".to_owned())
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
}
