use podnest_actions::areas::backups::{self as area, NewBackup, PODNEST, Schedule, Thing};
use podnest_core::{Error, Result, created_at_ms};
use podnest_db::{
    entities::{backup_plans, backups, jobs},
    kinds::{BackupReason, BackupState, JobKind, JobState},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};

use super::{Backups, recover::AFTER_LOSS};

const MINUTE: i64 = 60 * 1000;
/// How long after a planned backup failed it is made again, and then after that failed too.
const TRY_AGAIN: [i64; 3] = [10 * MINUTE, 60 * MINUTE, 4 * 60 * MINUTE];
const SHORT: i64 = 10 * MINUTE;
const LATEST_OFFLINE: i64 = 60 * MINUTE;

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
        let made = created_at_ms(last.as_ref().map_or(&plan.id, |last| &last.id));
        // A time that was over when somebody chose it is not one that was missed.
        let changed = area::changed_at(db, &plan.id).await?;
        let since = made.max(changed).unwrap_or_default();
        let schedule = Schedule::parse(&plan.schedule, &plan.time_zone)?;
        if schedule.after(since).is_some_and(|next| next <= self.engine.cx.clock.now_ms()) {
            return Ok(true);
        }
        match last {
            Some(last) if last.state == BackupState::Failed && changed <= made => {
                self.is_tried_again(db, plan, &schedule, &last).await
            }
            _ => Ok(false),
        }
    }

    /// Whether the plan's newest backup, which failed, is made again now. The next time of the
    /// schedule can be a week away, and a place that did not answer is often back in minutes.
    async fn is_tried_again(
        &self,
        db: &impl ConnectionTrait,
        plan: &backup_plans::Model,
        schedule: &Schedule,
        last: &backups::Model,
    ) -> Result<bool> {
        let id = plan.service_id.as_deref().unwrap_or(PODNEST);
        let offline = area::goes_offline(db, id, plan.part.as_deref()).await?;
        let waits = if offline { &TRY_AGAIN[..1] } else { &TRY_AGAIN[..] };
        let newest = backups::Entity::find()
            .filter(backups::Column::PlanId.eq(&plan.id))
            .order_by_desc(backups::Column::Id)
            .limit(waits.len() as u64 + 1)
            .all(db)
            .await?;
        // Those since the last time of the schedule.
        let same_time = |pair: &&[backups::Model]| {
            let made = |row: &backups::Model| created_at_ms(&row.id).unwrap_or_default();
            pair[1].state == BackupState::Failed
                && schedule.after(made(&pair[1])).is_none_or(|next| next > made(&pair[0]))
        };
        let again = newest.windows(2).take_while(same_time).count();
        let Some(wait) = waits.get(again) else { return Ok(false) };

        // One that a person canceled has no end, and is not made again.
        // The part after the prefix sorts by time, and a job is never older than its backup.
        let first = last.id.split_once('_').map_or("", |(_, time)| time);
        let jobs = jobs::Entity::find()
            .filter(jobs::Column::Id.gt(format!("job_{first}")))
            .filter(jobs::Column::Kind.eq(JobKind::Backup))
            .filter(jobs::Column::GroupKey.eq(id))
            .filter(jobs::Column::State.eq(JobState::Failed))
            .all(db)
            .await?;
        let job = jobs.iter().find(|job| job.payload.0["backup_id"] == *last.id);
        let Some((job, ended)) = job.and_then(|job| Some((job, job.finished_at?))) else {
            return Ok(false);
        };
        let late = self.engine.cx.clock.now_ms() - (ended + wait);
        // It stops an app, so not if that took long, and not at any later time of the day.
        let bothers = offline
            && (job.claimed_at.is_none_or(|began| ended - began > SHORT) || late > LATEST_OFFLINE);
        Ok(late >= 0 && !bothers)
    }
}
