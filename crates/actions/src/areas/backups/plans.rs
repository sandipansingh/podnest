//! When backups are made by themselves, and how many are kept.

use async_trait::async_trait;
use chrono::DateTime;
use chrono_tz::Tz;
use podnest_core::{Clock, Error, OrInternal, Result, Secret, SystemClock, created_at_ms, new_id};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backup_stores, backups, settings},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, ModelTrait, QueryFilter,
    },
    values::Sealed,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ByTime, DAY_MS, Kept, PODNEST, Schedule, Thing, calls, recovery::save, store_of_team,
    warnings_of,
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, audit::mark, register_action};

const MOST_KEPT: i64 = 10_000;

/// 0 means no limit, as when it is empty.
fn limit(field: &str, value: Option<i64>) -> Result<Option<i64>> {
    match value {
        None | Some(0) => Ok(None),
        Some(1..=MOST_KEPT) => Ok(value),
        Some(_) => Err(Error::invalid(field, format!("Use a number from 0 to {MOST_KEPT}."))),
    }
}

/// `calls` says which address it calls, without naming it.
fn describe(plan: &backup_plans::Model, by_time: Option<ByTime>, calls: Option<String>) -> Value {
    let mut all = json!({
        "store_id": plan.store_id,
        "schedule": plan.schedule,
        "time_zone": plan.time_zone,
        "keep_count": plan.keep_count,
        "keep_days": plan.keep_days,
        "enabled": plan.enabled,
    });
    // Left out without them: changes from before Podnest had these can still be undone.
    if let Some(ByTime { daily, weekly, monthly }) = by_time {
        all["keep_daily"] = daily.into();
        all["keep_weekly"] = weekly.into();
        all["keep_monthly"] = monthly.into();
    }
    if let Some(calls) = calls {
        all["call_url"] = calls.into();
    }
    all
}

/// For an address that is not saved yet.
const NEW_CALL: &str = "a new address";

fn shown(sealed: &Option<Sealed>) -> Option<String> {
    sealed.as_ref().map(mark)
}

fn changed_key(plan_id: &str) -> String {
    format!("backups.plan_changed:{plan_id}")
}

/// When somebody last changed when a plan runs, or brought it back. Times before that are over.
pub async fn changed_at(db: &impl ConnectionTrait, plan_id: &str) -> Result<Option<i64>> {
    let key = settings::Column::Key.eq(changed_key(plan_id));
    let saved = settings::Entity::find().filter(key).one(db).await?;
    Ok(saved.and_then(|row| row.value?.0.as_i64()))
}

async fn save_changed(cx: &Cx, tx: &WriteTx, plan_id: &str) -> Result<()> {
    save(tx, &changed_key(plan_id), json!(cx.clock.now_ms())).await
}

/// What `settings` holds about plans that are removed.
pub(super) async fn forget<'a>(
    tx: &WriteTx,
    plan_ids: impl IntoIterator<Item = &'a str> + Clone,
) -> Result<()> {
    ByTime::forget(tx, plan_ids.clone()).await?;
    settings::Entity::delete_many()
        .filter(
            settings::Column::Key
                .is_in(plan_ids.into_iter().flat_map(|id| [changed_key(id), calls::key(id)])),
        )
        .exec(&**tx)
        .await?;
    Ok(())
}

/// A plan and what it protects. A plan of a service in the bin counts as missing.
async fn find(tx: &WriteTx, id: &str) -> Result<(backup_plans::Model, Thing)> {
    let missing = || Error::not_found("backup plan");
    let plan = backup_plans::Entity::find_by_id(id).one(&**tx).await?.ok_or_else(missing)?;
    let thing = Thing::find_saved(&**tx, plan.service_id.as_deref(), plan.part.as_deref()).await?;
    Ok((plan, thing))
}

/// Checks everything a person filled in.
async fn check(
    tx: &WriteTx,
    plan: &mut backup_plans::Model,
    by_time: ByTime,
    team_id: &str,
) -> Result<backup_stores::Model> {
    let store = store_of_team(&**tx, &plan.store_id, team_id).await?;
    plan.schedule = plan.schedule.trim().to_owned();
    Schedule::parse(&plan.schedule, &plan.time_zone)?;
    plan.keep_count = limit("keep_count", plan.keep_count)?;
    plan.keep_days = limit("keep_days", plan.keep_days)?;
    limit("keep_daily", Some(by_time.daily))?;
    limit("keep_weekly", Some(by_time.weekly))?;
    limit("keep_monthly", Some(by_time.monthly))?;
    // One of them would delete what the other one keeps.
    let other = [("keep_count", plan.keep_count), ("keep_days", plan.keep_days)];
    if let Some((field, _)) = other.iter().find(|(_, limit)| limit.is_some())
        && by_time.any().is_some()
    {
        return Err(Error::invalid(
            *field,
            "Leave this empty, or do not keep backups by day, week and month.",
        ));
    }
    Ok(store)
}

/// Which backups a change deletes. Undo does not bring them back, so a person sees them first.
fn warn_of_lost(lost: &[backups::Model], zone: &str) -> Option<String> {
    const NAMED: usize = 10;
    let zone: Tz = zone.parse().unwrap_or_default();
    let time = |row: &backups::Model| {
        let made = DateTime::from_timestamp_millis(created_at_ms(&row.id)?)?;
        Some(made.with_timezone(&zone).format("%-d %B %Y at %H:%M").to_string())
    };
    let times: Vec<_> = lost.iter().filter_map(time).collect();
    let (newest, oldest) = (times.first()?, times.last()?);
    let what = match times.len() {
        1 => format!("The backup from {newest} is"),
        count @ 2..=NAMED => format!("{count} backups are"),
        count => format!("{count} backups from {oldest} to {newest} are"),
    };
    let list = match times.len() {
        2..=NAMED => format!(" They are from {}.", times.join(", ")),
        _ => String::new(),
    };
    let them = if times.len() == 1 { "it" } else { "them" };
    Some(format!("{what} deleted soon after this, and Undo does not bring {them} back.{list}"))
}

#[derive(Serialize, Deserialize)]
pub struct CreatePlan {
    #[serde(flatten)]
    row: backup_plan::Row,
    #[serde(default)]
    offline: bool,
    /// What a person typed.
    #[serde(default, with = "typed", skip_serializing_if = "Option::is_none")]
    call_url: Option<Secret>,
    /// What a deleted plan had. Only undo has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_sealed: Option<String>,
}

/// Keeps the real value. The arguments of an action are always sealed.
mod typed {
    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(url: &Option<Secret>, to: S) -> Result<S::Ok, S::Error> {
        url.as_ref().map(Secret::expose).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Secret>, D::Error> {
        Option::deserialize(from)
    }
}

/// The table's row, as it is saved for plans and undo.
mod backup_plan {
    use podnest_db::entities::backup_plans::Model;
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Serialize, Deserialize)]
    pub struct Row {
        pub id: String,
        /// Or `PODNEST`.
        pub service_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub part: Option<String>,
        pub store_id: String,
        pub schedule: String,
        pub time_zone: String,
        pub keep_count: Option<i64>,
        pub keep_days: Option<i64>,
        pub enabled: bool,
        #[serde(default)]
        pub by_time: super::ByTime,
    }

    impl From<Row> for Model {
        fn from(row: Row) -> Self {
            Self {
                id: row.id,
                service_id: Some(row.service_id).filter(|id| id != super::super::PODNEST),
                part: row.part,
                store_id: row.store_id,
                schedule: row.schedule,
                time_zone: row.time_zone,
                keep_count: row.keep_count,
                keep_days: row.keep_days,
                enabled: row.enabled,
            }
        }
    }
}

impl CreatePlan {
    /// Without a time zone, the schedule is read as UTC.
    pub fn new(
        service_id: String,
        store_id: String,
        schedule: String,
        time_zone: Option<String>,
        keep_count: Option<i64>,
        keep_days: Option<i64>,
    ) -> Self {
        let row = backup_plan::Row {
            id: new_id("bpl"),
            service_id,
            part: None,
            store_id,
            schedule,
            time_zone: time_zone.unwrap_or_else(|| "UTC".to_owned()),
            keep_count,
            keep_days,
            enabled: true,
            by_time: ByTime::default(),
        };
        Self { row, offline: false, call_url: None, call_sealed: None }
    }

    /// The newest of so many days, weeks and months, in place of a number or an age.
    pub fn by_time(mut self, by_time: ByTime) -> Self {
        self.row.by_time = by_time;
        self
    }

    /// Calls this address after each good backup.
    pub fn calling(mut self, url: Option<Secret>) -> Self {
        self.call_url = url.filter(|url| !url.expose().trim().is_empty());
        self
    }

    /// Only this database inside a project, by its name in the Compose file.
    pub fn only(mut self, part: Option<String>) -> Self {
        self.row.part = part;
        self
    }

    async fn thing(&self, tx: &WriteTx) -> Result<Thing> {
        Thing::find(&**tx, &self.row.service_id, self.row.part.as_deref()).await
    }

    /// What `goes_offline` says about the service. A wrong answer is refused.
    pub fn offline(self, offline: bool) -> Self {
        Self { offline, ..self }
    }

    async fn checked(&self, tx: &WriteTx) -> Result<(backup_plans::Model, Vec<String>)> {
        let thing = self.thing(tx).await?;
        thing.check_told(self.offline)?;
        let mut row = self.row.clone().into();
        let store = check(tx, &mut row, self.row.by_time, thing.team_id()).await?;
        if let Some(url) = &self.call_url {
            calls::check(&**tx, url, thing.team_id()).await?;
        }
        let warnings = thing.warnings(&**tx, &store).await?;
        Ok((row, warnings))
    }

    /// For a service with files that is made together with this plan, so that it is not there yet.
    /// What the plan will be, and what to know about it.
    pub(in crate::areas) async fn check_for_new(
        &self,
        tx: &WriteTx,
        team_id: &str,
    ) -> Result<(Value, Vec<String>)> {
        let mut row = self.row.clone().into();
        let store = check(tx, &mut row, self.row.by_time, team_id).await?;
        Ok((describe(&row, self.row.by_time.any(), None), warnings_of(&store, false, true)))
    }
}

register_action!(CreatePlan);

#[async_trait]
impl Action for CreatePlan {
    const NAME: &'static str = "backups.plans.create";
    const PERMISSION: &'static str = "backups.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    fn risk(&self) -> Risk {
        if self.offline { Risk::Risky } else { Self::RISK }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let thing = self.thing(tx).await?;
        Ok(thing.target("backup plan", &self.row.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(self.thing(tx).await?.needs_to_stop())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, warnings) = self.checked(tx).await?;
        let calls = self.call_url.is_some() || self.call_sealed.is_some();
        let calls = calls.then(|| NEW_CALL.to_owned());
        let after = describe(&row, self.row.by_time.any(), calls);
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (row, _) = self.checked(tx).await?;
        self.thing(tx).await?.check_part(cx, tx).await?;
        let by_time = self.row.by_time.any();
        let call = match &self.call_url {
            Some(url) => Some(calls::seal(&cx.secrets, &self.row.id, url)?),
            None => self.call_sealed.clone().map(Into::into),
        };
        let expects = describe(&row, by_time, shown(&call));
        backup_plans::Entity::insert(row.into_active_model()).exec_without_returning(&**tx).await?;
        ByTime::save(tx, &self.row.id, by_time).await?;
        calls::save(tx, &self.row.id, call).await?;
        // Its ID may be much older: it waited for an approval, or comes back after it was deleted.
        save_changed(cx, tx, &self.row.id).await?;
        let args = json!({ "id": self.row.id });
        Ok((Ref { id: self.row.id.clone() }, Undo::Run { action: DeletePlan::NAME, args, expects }))
    }
}

/// Brings a deleted plan back as it was. Its older backups stay on their own.
#[derive(Serialize, Deserialize)]
pub struct PutBackPlan(CreatePlan);

register_action!(PutBackPlan);

#[async_trait]
impl Action for PutBackPlan {
    // The bin finds deleted things by this ending.
    const NAME: &'static str = "backups.plans.restore";
    const PERMISSION: &'static str = "backups.delete";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    fn risk(&self) -> Risk {
        self.0.risk()
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.0.target(tx).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.0.needs(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.preview(tx).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.0.apply(cx, tx).await
    }
}

/// What to change. What is empty stays as it is, and 0 takes a limit away.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PlanEdit {
    pub store_id: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
    pub keep_daily: Option<i64>,
    pub keep_weekly: Option<i64>,
    pub keep_monthly: Option<i64>,
    pub enabled: Option<bool>,
    /// Called after each good backup. An empty text takes it away.
    #[serde(default, with = "typed", skip_serializing_if = "Option::is_none")]
    pub call_url: Option<Secret>,
}

#[derive(Serialize, Deserialize)]
pub struct ChangePlan {
    pub id: String,
    pub edit: PlanEdit,
}

/// A plan with what it keeps by time.
type Full = (backup_plans::Model, Option<ByTime>);

impl PlanEdit {
    /// What the plan calls after this change.
    fn call(&self, cx: &Cx, id: &str, had: &Option<Sealed>) -> Result<Option<Sealed>> {
        let Some(url) = &self.call_url else { return Ok(had.clone()) };
        if url.expose().trim().is_empty() {
            return Ok(None);
        }
        // The same address keeps its seal, so that the changes before this one can be undone.
        let same = had.as_ref().filter(|old| {
            let old = cx.secrets.open(old.as_str(), &calls::key(id));
            old.is_ok_and(|old| old == url.expose().trim().as_bytes())
        });
        same.map_or_else(|| calls::seal(&cx.secrets, id, url), |old| Ok(old.clone())).map(Some)
    }
}

impl ChangePlan {
    async fn rows(&self, tx: &WriteTx) -> Result<(Full, Full, Vec<String>)> {
        let (old, thing) = find(tx, &self.id).await?;
        let edit = self.edit.clone();
        let mut new = backup_plans::Model {
            id: old.id.clone(),
            service_id: old.service_id.clone(),
            part: old.part.clone(),
            store_id: edit.store_id.unwrap_or_else(|| old.store_id.clone()),
            schedule: edit.schedule.unwrap_or_else(|| old.schedule.clone()),
            time_zone: edit.time_zone.unwrap_or_else(|| old.time_zone.clone()),
            keep_count: edit.keep_count.or(old.keep_count),
            keep_days: edit.keep_days.or(old.keep_days),
            enabled: edit.enabled.unwrap_or(old.enabled),
        };
        let had = ByTime::of(&**tx, &self.id).await?;
        let before = had.unwrap_or_default();
        let keeps = ByTime {
            daily: edit.keep_daily.unwrap_or(before.daily),
            weekly: edit.keep_weekly.unwrap_or(before.weekly),
            monthly: edit.keep_monthly.unwrap_or(before.monthly),
        };
        let store = check(tx, &mut new, keeps, thing.team_id()).await?;
        if let Some(url) = &self.edit.call_url
            && !url.expose().trim().is_empty()
        {
            calls::check(&**tx, url, thing.team_id()).await?;
        }
        let moved = old.store_id != new.store_id;
        let warnings = if moved { thing.warnings(&**tx, &store).await? } else { Vec::new() };
        Ok(((old, had), (new, keeps.any()), warnings))
    }
}

register_action!(ChangePlan);

#[async_trait]
impl Action for ChangePlan {
    const NAME: &'static str = "backups.plans.change";
    const PERMISSION: &'static str = "backups.update";
    /// It can switch the backups off, or have older ones deleted.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id).await?.1.target("backup plan", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(find(tx, &self.id).await?.1.needs_to_stop())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let ((old, had), (new, keeps), mut warnings) = self.rows(tx).await?;
        let lost = Kept::load(&**tx).await?.lost(&new, keeps, SystemClock.now_ms());
        warnings.extend(warn_of_lost(&lost, &new.time_zone));
        if old.enabled && !new.enabled {
            warnings.push("No more backups are made until it is switched on again.".to_owned());
        }
        let called = shown(&calls::saved(&**tx, &self.id).await?);
        let calls = match &self.edit.call_url {
            None => called.clone(),
            Some(url) if url.expose().trim().is_empty() => None,
            Some(_) => Some(NEW_CALL.to_owned()),
        };
        let (before, after) = (describe(&old, had, called), describe(&new, keeps, calls));
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let ((old, had), (new, keeps), _) = self.rows(tx).await?;
        if old.keep_days != new.keep_days {
            let made = backups::Entity::find().filter(backups::Column::PlanId.eq(&self.id));
            for backup in made.all(&**tx).await? {
                let expires_at = expiry(&new, created_at_ms(&backup.id).unwrap_or_default());
                let mut backup = backup.into_active_model();
                backup.expires_at = Set(expires_at);
                backup.update(&**tx).await?;
            }
        }
        ByTime::save(tx, &self.id, keeps).await?;
        let runs = |plan: &backup_plans::Model| {
            (plan.schedule.clone(), plan.time_zone.clone(), plan.enabled)
        };
        if runs(&old) != runs(&new) {
            save_changed(cx, tx, &self.id).await?;
        }
        let called = calls::saved(&**tx, &self.id).await?;
        let calls = self.edit.call(cx, &self.id, &called)?;
        let expects = describe(&new, keeps, shown(&calls));
        let before = calls::call_url(&**tx, &cx.secrets, &self.id).await?;
        calls::save(tx, &self.id, calls).await?;
        let row = new.into_active_model().reset_all();
        row.update(&**tx).await?;
        let had = had.unwrap_or_default();
        let edit = PlanEdit {
            store_id: Some(old.store_id),
            schedule: Some(old.schedule),
            time_zone: Some(old.time_zone),
            keep_count: Some(old.keep_count.unwrap_or(0)),
            keep_days: Some(old.keep_days.unwrap_or(0)),
            keep_daily: Some(had.daily),
            keep_weekly: Some(had.weekly),
            keep_monthly: Some(had.monthly),
            enabled: Some(old.enabled),
            call_url: self.edit.call_url.is_some().then(|| before.unwrap_or_default()),
        };
        let args = serde_json::to_value(Self { id: self.id.clone(), edit }).internal()?;
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

/// When a backup of this plan, made at this time, is no longer kept.
pub fn expiry(plan: &backup_plans::Model, made_at: i64) -> Option<i64> {
    plan.keep_days.map(|days| made_at + days * DAY_MS)
}

/// Ends a plan. The backups that it made stay until they expire or are deleted.
#[derive(Serialize, Deserialize)]
pub struct DeletePlan {
    pub id: String,
}

register_action!(DeletePlan);

#[async_trait]
impl Action for DeletePlan {
    const NAME: &'static str = "backups.plans.delete";
    const PERMISSION: &'static str = "backups.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id).await?.1.target("backup plan", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let by_time = ByTime::of(&**tx, &self.id).await?;
        let (plan, _) = find(tx, &self.id).await?;
        let called = shown(&calls::saved(&**tx, &self.id).await?);
        let before = describe(&plan, by_time, called);
        // Its place keeps the newest one only for a plan that is switched on.
        let off = backup_plans::Model { enabled: false, ..plan };
        let lost = Kept::load(&**tx).await?.lost(&off, by_time, SystemClock.now_ms());
        let warnings = match warn_of_lost(&lost, &off.time_zone) {
            None => vec!["No more backups are made by this plan. Those it made stay.".into()],
            Some(lost) => vec!["No more backups are made by this plan.".into(), lost],
        };
        Ok(Change { before, after: Value::Null, warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (plan, thing) = find(tx, &self.id).await?;
        let row = backup_plan::Row {
            id: plan.id.clone(),
            service_id: thing.service_id().unwrap_or(PODNEST).to_owned(),
            part: plan.part.clone(),
            store_id: plan.store_id.clone(),
            schedule: plan.schedule.clone(),
            time_zone: plan.time_zone.clone(),
            keep_count: plan.keep_count,
            keep_days: plan.keep_days,
            enabled: plan.enabled,
            by_time: ByTime::of(&**tx, &self.id).await?.unwrap_or_default(),
        };
        // It may have volumes by the time the plan comes back.
        let called = calls::saved(&**tx, &self.id).await?;
        let call_sealed = called.map(|sealed| sealed.as_str().to_owned());
        let again = PutBackPlan(CreatePlan { row, offline: true, call_url: None, call_sealed });
        plan.delete(&**tx).await?;
        forget(tx, [&*self.id]).await?;
        let undo = Undo::Run {
            action: PutBackPlan::NAME,
            args: serde_json::to_value(again).internal()?,
            expects: Value::Null,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
