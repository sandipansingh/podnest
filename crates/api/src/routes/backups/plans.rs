use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::backups::{
        ByTime, ChangePlan, CreatePlan, DeletePlan, PODNEST, PlanEdit, Schedule, Thing,
        goes_offline, plans_that_call,
    },
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::{backup_plans, backups},
    kinds::BackupState,
    sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list_plans))
        .read(routes!(read_plan))
        .change::<CreatePlan>(routes!(create_plan))
        .change::<ChangePlan>(routes!(change_plan))
        .change::<DeletePlan>(routes!(delete_plan))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct BackupPlan {
    pub id: String,
    /// Empty means Podnest's own data
    pub service_id: Option<String>,
    /// Only this database inside a Compose project, by its name in the file. Empty means everything
    pub part: Option<String>,
    pub store_id: String,
    /// Five cron fields: minute, hour, day of the month, month, day of the week
    pub schedule: String,
    /// Such as `Asia/Kolkata`
    pub time_zone: String,
    /// Empty means that the number of backups has no limit
    pub keep_count: Option<i64>,
    /// Empty means that their age has no limit
    pub keep_days: Option<i64>,
    /// The newest backup of so many days, in the time zone of the plan. Days without one do not count
    pub keep_daily: Option<i64>,
    /// The newest backup of so many weeks, from Monday to Sunday
    pub keep_weekly: Option<i64>,
    /// The newest backup of so many months
    pub keep_monthly: Option<i64>,
    pub enabled: bool,
    /// Empty while it is switched off
    pub next_run_at: Option<i64>,
    /// What its newest backup does not hold of the database's server, each in words
    // Always sent. Optional in the description, so that older programs still fit.
    #[schema(required = false)]
    pub left_out: Vec<String>,
    /// Whether it calls an address after each good backup. The address itself is never shown
    #[schema(required = false)]
    pub calls: bool,
}

impl BackupPlan {
    fn show(row: backup_plans::Model, by_time: Option<ByTime>, now_ms: i64) -> Self {
        let by_time = by_time.unwrap_or_default();
        let some = |count| Some(count).filter(|&count| count > 0);
        let next = || Schedule::parse(&row.schedule, &row.time_zone).ok()?.after(now_ms);
        Self {
            next_run_at: row.enabled.then(next).flatten(),
            id: row.id,
            service_id: row.service_id,
            part: row.part,
            store_id: row.store_id,
            schedule: row.schedule,
            time_zone: row.time_zone,
            keep_count: row.keep_count,
            keep_days: row.keep_days,
            keep_daily: some(by_time.daily),
            keep_weekly: some(by_time.weekly),
            keep_monthly: some(by_time.monthly),
            enabled: row.enabled,
            left_out: Vec::new(),
            calls: false,
        }
    }
}

async fn add_more(db: &impl ConnectionTrait, plans: &mut [BackupPlan]) -> Result<()> {
    let calls = plans_that_call(db).await?;
    for plan in plans.iter_mut() {
        plan.calls = calls.contains(&plan.id);
    }
    for plan in plans.iter_mut().filter(|plan| plan.service_id.is_some() && plan.part.is_none()) {
        let newest = backups::Entity::find()
            .filter(backups::Column::PlanId.eq(&plan.id))
            .filter(backups::Column::State.eq(BackupState::Done))
            .order_by_desc(backups::Column::Id)
            .one(db)
            .await?;
        let saved = newest.and_then(|backup| backup.left_out);
        plan.left_out = saved.as_ref().and_then(super::left_out).unwrap_or_default();
    }
    Ok(())
}

/// Only those of one service.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OfService {
    service_id: Option<String>,
}

/// Backup plans
#[utoipa::path(get, path = "/backup-plans", operation_id = "list_backup_plans",
    params(PageQuery, OfService), responses((status = 200, body = Page<BackupPlan>)))]
async fn list_plans(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(only): Query<OfService>,
) -> Answer<Page<BackupPlan>> {
    let db = state.cx.db.read();
    let places = Places::load(db, &caller.access).await?;
    let ids = places.with(&caller.access, "backups.read", "backup plan");
    let mut allowed =
        Condition::any().add(backup_plans::Column::ServiceId.in_subquery(Places::services(ids)));
    let own = Thing::find(db, PODNEST, None).await?.target("backup plan", "");
    if caller.access.allows("backups.read", &own) {
        allowed = allowed.add(backup_plans::Column::ServiceId.is_null());
    }
    let mut rows = backup_plans::Entity::find().filter(allowed);
    if let Some(id) = only.service_id {
        rows = rows.filter(backup_plans::Column::ServiceId.eq(id));
    }
    let now = state.cx.clock.now_ms();
    let id_of = |row: &backup_plans::Model| row.id.clone();
    let all = ByTime::all(db).await?;
    let show = |row: backup_plans::Model| {
        let by_time = all.get(&row.id).copied().flatten();
        Some(BackupPlan::show(row, by_time, now))
    };
    let id = backup_plans::Column::Id;
    let mut page = page.read(db, rows, id, Order::OldestFirst, id_of, show).await?;
    add_more(db, &mut page.items).await?;
    Ok(Json(page))
}

/// One backup plan
#[utoipa::path(get, path = "/backup-plans/{id}", operation_id = "read_backup_plan",
    params(("id" = String, Path)), responses((status = 200, body = BackupPlan)))]
async fn read_plan(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<BackupPlan> {
    let missing = || Error::not_found("backup plan");
    let db = state.cx.db.read();
    let row = backup_plans::Entity::find_by_id(&id).one(db).await?.ok_or_else(missing)?;
    let thing = Thing::find_saved(db, row.service_id.as_deref(), row.part.as_deref()).await?;
    caller.require("backups.read", &thing.target("backup plan", &id))?;
    let by_time = ByTime::of(db, &id).await?;
    let mut plan = [BackupPlan::show(row, by_time, state.cx.clock.now_ms())];
    add_more(db, &mut plan).await?;
    let [plan] = plan;
    Ok(Json(plan))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewBackupPlan {
    /// `podnest` for Podnest's own data
    pub service_id: String,
    /// Only this database inside a Compose project, by its name in the file. Empty means everything
    pub part: Option<String>,
    pub store_id: String,
    /// Five cron fields, such as `0 3 * * *` for every day at 3
    pub schedule: String,
    /// Such as `Asia/Kolkata`. UTC if it is left out
    pub time_zone: Option<String>,
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
    /// The newest backup of so many days. Not together with `keep_count` or `keep_days`
    pub keep_daily: Option<i64>,
    /// The newest backup of so many weeks, from Monday to Sunday
    pub keep_weekly: Option<i64>,
    /// The newest backup of so many months
    pub keep_monthly: Option<i64>,
    /// Called with GET after each good backup, such as the address of a check at healthchecks.io. It
    /// is kept like a password
    #[schema(value_type = Option<String>)]
    pub call_url: Option<Secret>,
}

/// Back up regularly
#[utoipa::path(post, path = "/backup-plans", operation_id = "create_backup_plan",
    request_body = NewBackupPlan, responses((status = 200, body = Changed<Id>)))]
async fn create_plan(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewBackupPlan>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let offline = goes_offline(state.cx.db.read(), &new.service_id, new.part.as_deref()).await?;
    let action = CreatePlan::new(
        new.service_id,
        new.store_id,
        new.schedule,
        new.time_zone,
        new.keep_count,
        new.keep_days,
    )
    .by_time(ByTime {
        daily: new.keep_daily.unwrap_or(0),
        weekly: new.keep_weekly.unwrap_or(0),
        monthly: new.keep_monthly.unwrap_or(0),
    })
    .calling(new.call_url)
    .only(new.part)
    .offline(offline);
    caller.change(&state, plan, action).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditBackupPlan {
    pub store_id: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    /// `0` takes the limit away
    pub keep_count: Option<i64>,
    /// `0` takes the limit away
    pub keep_days: Option<i64>,
    /// `0` keeps none by day. Not together with `keep_count` or `keep_days`
    pub keep_daily: Option<i64>,
    /// `0` keeps none by week
    pub keep_weekly: Option<i64>,
    /// `0` keeps none by month
    pub keep_monthly: Option<i64>,
    pub enabled: Option<bool>,
    /// Called with GET after each good backup, such as the address of a check at healthchecks.io. It
    /// is kept like a password. An empty text takes it away
    #[schema(value_type = Option<String>)]
    pub call_url: Option<Secret>,
}

/// Change a backup plan
#[utoipa::path(patch, path = "/backup-plans/{id}", operation_id = "change_backup_plan",
    params(("id" = String, Path)), request_body = EditBackupPlan,
    responses((status = 200, body = Changed<Id>)))]
async fn change_plan(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditBackupPlan>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let edit = PlanEdit {
        store_id: edit.store_id,
        schedule: edit.schedule,
        time_zone: edit.time_zone,
        keep_count: edit.keep_count,
        keep_days: edit.keep_days,
        keep_daily: edit.keep_daily,
        keep_weekly: edit.keep_weekly,
        keep_monthly: edit.keep_monthly,
        enabled: edit.enabled,
        call_url: edit.call_url,
    };
    caller.change(&state, plan, ChangePlan { id, edit }).await
}

/// Delete a backup plan. Its backups stay
#[utoipa::path(delete, path = "/backup-plans/{id}", operation_id = "delete_backup_plan",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_plan(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeletePlan { id }).await
}
