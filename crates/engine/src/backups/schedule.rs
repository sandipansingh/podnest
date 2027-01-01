use podnest_actions::areas::backups::{self as area, NewBackup, PODNEST, Schedule, Thing};
use podnest_core::{Error, Result, created_at_ms};
use podnest_db::{
    entities::{backup_plans, backups, jobs},
    kinds::{BackupReason, BackupState, JobKind, JobState},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};

use super::{Backups, recover::AFTER_LOSS};

impl Backups<'_> {
    /// Starts the backups that are due. One that was missed while Podnest was off is made now, and
    /// only once, no matter how many were missed.
    pub async fn start_due(&self) -> Result<()> {
        let cx = &self.engine.cx;
        let plans = backup_plans::Entity::find()
            .filter(backup_plans::Column::Enabled.eq(true))
            .all(cx.db.read())
            .await?;
        for plan in plans {
            // One plan that does not work must not hold up the others.
            if let Err(error) = self.start_if_due(&plan).await {
                tracing::error!("the backup plan {}: {error}", plan.id);
            }
        }
        Ok(())
    }

    async fn start_if_due(&self, plan: &backup_plans::Model) -> Result<()> {
        let cx = &self.engine.cx;
        if !self.is_due(cx.db.read(), plan).await? {
            return Ok(());
        }
        let thing =
            match Thing::find_saved(cx.db.read(), plan.service_id.as_deref(), plan.part.as_deref())
                .await
            {
                Err(Error::NotFound { .. }) => return Ok(()),
                thing => thing?,
            };
        // Nothing changes in it meanwhile. It is backed up when it runs again.
        if thing.check_ready(cx.db.read()).await.is_err() {
            return Ok(());
        }
        // The server was lost, and the data is not back yet. A backup of the empty database would
        // only push out the good ones.
        if let Some(id) = &plan.service_id
            && self.waits_for_its_data(id).await?
        {
            return Ok(());
        }
        let tx = cx.db.begin_write().await?;
        // A person may have changed it since.
        let now = backup_plans::Entity::find_by_id(&plan.id).one(&*tx).await?;
        if now.as_ref() != Some(plan) || !self.is_due(&*tx, plan).await? {
            return Ok(());
        }
        let new = NewBackup {
            service_id: thing.service_id().unwrap_or(PODNEST).to_owned(),
            part: plan.part.clone(),
            store_id: plan.store_id.clone(),
            plan_id: Some(plan.id.clone()),
            reason: BackupReason::Schedule,
            expires_at: area::expiry(plan, cx.clock.now_ms()),
        };
        area::enqueue(cx, &tx, new).await?;
        tx.commit().await
    }

    async fn waits_for_its_data(&self, service_id: &str) -> Result<bool> {
        let last = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(service_id))
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .order_by_desc(jobs::Column::Id)
            .one(self.engine.cx.db.read())
            .await?;
        let after_loss = |job: &jobs::Model| job.payload.0[AFTER_LOSS] == true;
        Ok(last.is_some_and(|job| after_loss(&job) && job.state != JobState::Done))
    }

    /// Whether a time of the schedule has passed since the last backup, or since the plan was made or
    /// changed.
    async fn is_due(&self, db: &impl ConnectionTrait, plan: &backup_plans::Model) -> Result<bool> {
        let last = backups::Entity::find()
            .filter(backups::Column::PlanId.eq(&plan.id))
            .order_by_desc(backups::Column::Id)
            .one(db)
            .await?;
        let waits = [BackupState::Queued, BackupState::Running];
        if last.as_ref().is_some_and(|last| waits.contains(&last.state)) {
            return Ok(false);
        }
        let since = created_at_ms(last.as_ref().map_or(&plan.id, |last| &last.id));
        // A time that was over when somebody chose it is not one that was missed.
        let changed = area::changed_at(db, &plan.id).await?;
        let since = since.max(changed).unwrap_or_default();
        let next = Schedule::parse(&plan.schedule, &plan.time_zone)?.after(since);
        Ok(next.is_some_and(|next| next <= self.engine.cx.clock.now_ms()))
    }
}
