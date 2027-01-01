//! What happened in a project in the last 30 days, on one page that can be printed for a customer.
//! It only reads what other parts saved. Uptime checks are kept for as long, so there is no older
//! month.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::request_logs::{self, DAY_MS, VIEWS, VISITORS};
use podnest_core::{Error, OrInternal, Result, created_at_ms};
use podnest_db::{
    entities::{alerts, backups, deploys, services, uptime_checks, visitor_counts},
    kinds::{BackupReason, BackupState, DeployState, ServiceKind},
    sea_orm::{
        ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        sea_query::Expr,
    },
};
use serde::Serialize;
use tokio::sync::Semaphore;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Places, Routes};

const DAYS: i64 = 30;
/// More do not fit on a page that somebody reads.
const MOST_OUTAGES: usize = 50;
/// What a customer calls an outage. Other alerts are for the team.
const OUTAGES: [&str; 2] = ["site.down", "app.crashing"];

/// It reads many numbers, so only one at a time.
static ONE: Semaphore = Semaphore::const_new(1);

#[derive(Debug, Serialize, ToSchema)]
pub struct Month {
    pub project_name: String,
    /// The first and the last moment it is about, in milliseconds
    pub from: i64,
    pub until: i64,
    /// What you may see of the project, without what is in the bin
    pub services: Vec<MonthOfService>,
    /// The newest first, 50 at most
    pub outages: Vec<Outage>,
    /// How many more outages there were
    pub more_outages: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MonthOfService {
    pub id: String,
    pub name: String,
    pub kind: ServiceKind,
    pub environment_name: String,
    /// Percent of the checks that got an answer, rounded down. Empty without any check
    pub uptime: Option<f64>,
    /// On how many of the 30 days it was checked
    pub checked_days: i64,
    /// New versions that went live
    pub deploys: usize,
    pub failed_deploys: usize,
    /// Backups that worked, without the copies that Podnest makes before a restore
    pub backups: usize,
    pub failed_backups: usize,
    pub last_backup_at: Option<i64>,
    /// People, counted once a day. Empty while nobody is counted
    pub visitors: Option<i64>,
    pub views: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Outage {
    pub service_name: String,
    /// `site.down` or `app.crashing`
    pub rule: String,
    pub from: i64,
    /// Empty while it goes on
    pub until: Option<i64>,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

/// The last 30 days of a project on one page
///
/// Uptime, outages, new versions, backups and visitors of each service.
#[utoipa::path(get, path = "/projects/{id}/month", operation_id = "read_project_month",
    params(("id" = String, Path)), responses((status = 200, body = Month)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(project_id): Path<String>,
) -> Answer<Month> {
    let db = state.cx.db.read();
    let until = state.cx.clock.now_ms();
    let from = until - DAYS * DAY_MS;
    let places = Places::load(db, &caller.access).await?;
    let mut ids = places.with(&caller.access, "services.read", "service");
    ids.retain(|id| places.get(id).is_some_and(|place| place.project.id == project_id));
    for permission in ["usage.read", "deploys.read", "backups.read"] {
        let allowed = places.with(&caller.access, permission, "service");
        ids.retain(|id| allowed.contains(id));
    }
    let project = ids.first().and_then(|id| places.get(id));
    let project_name = project.ok_or_else(|| Error::not_found("project"))?.project.name.clone();
    let rows = services::Entity::find()
        .filter(services::Column::EnvironmentId.is_in(ids))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Name)
        .all(db)
        .await?;
    let ids: Vec<_> = rows.iter().map(|row| row.id.clone()).collect();

    let _place = ONE.acquire().await.internal()?;
    let checks = checks(state.cx.db.usage(), &ids, from).await?;
    let visits = visits(state.cx.db.usage(), &ids, from).await?;
    let on = request_logs::all_on(db).await?;
    // A deploy that failed before it began has no other time than the one in its ID.
    let recent = |id: &str| created_at_ms(id).is_some_and(|at| at >= from);
    let deploys: Vec<(String, String, DeployState, Option<i64>)> = deploys::Entity::find()
        .select_only()
        .columns([
            deploys::Column::Id,
            deploys::Column::ServiceId,
            deploys::Column::State,
            deploys::Column::LiveAt,
        ])
        .filter(deploys::Column::ServiceId.is_in(&ids))
        .into_tuple()
        .all(db)
        .await?;
    let backups = backups::Entity::find()
        .filter(backups::Column::ServiceId.is_in(&ids))
        .filter(
            backups::Column::Reason.is_not_in([BackupReason::BeforeRestore, BackupReason::Upload]),
        )
        .all(db)
        .await?;
    let backups: Vec<_> = backups.into_iter().filter(|row| recent(&row.id)).collect();
    let outages = alerts::Entity::find()
        .filter(alerts::Column::ServiceId.is_in(&ids))
        .filter(alerts::Column::Rule.is_in(OUTAGES))
        .filter(
            Condition::any()
                .add(alerts::Column::ClosedAt.is_null())
                .add(alerts::Column::ClosedAt.gte(from)),
        )
        .order_by_desc(alerts::Column::OpenedAt)
        .all(db)
        .await?;

    let names: HashMap<_, _> = rows.iter().map(|row| (row.id.clone(), row.name.clone())).collect();
    let services = rows.into_iter().filter_map(|row| {
        let place = places.get(&row.environment_id)?;
        let (days, all, failed) = checks.get(&row.id).copied().unwrap_or_default();
        let of = || deploys.iter().filter(|(_, service_id, ..)| *service_id == row.id);
        let worked = |backup: &backups::Model| {
            backup.state == BackupState::Done && backup.verify_result.is_none()
        };
        let own = || backups.iter().filter(|one| one.service_id.as_ref() == Some(&row.id));
        let broken = |backup: &&backups::Model| {
            backup.state == BackupState::Failed || backup.verify_result.is_some()
        };
        let counted = |kind: &str| {
            let sum = visits.get(&(row.id.clone(), kind.to_owned())).copied();
            sum.or_else(|| on.contains(&row.id).then_some(0))
        };
        Some(MonthOfService {
            environment_name: place.environment.name.clone(),
            uptime: (all > 0).then(|| ((all - failed) * 10_000 / all) as f64 / 100.0),
            checked_days: days,
            deploys: of().filter(|(.., live_at)| live_at.is_some_and(|at| at >= from)).count(),
            failed_deploys: of()
                .filter(|(id, _, state, _)| *state == DeployState::Failed && recent(id))
                .count(),
            backups: own().filter(|one| worked(one)).count(),
            failed_backups: own().filter(broken).count(),
            last_backup_at: own()
                .filter(|one| worked(one))
                .filter_map(|one| created_at_ms(&one.id))
                .max(),
            visitors: counted(VISITORS),
            views: counted(VIEWS),
            id: row.id,
            name: row.name,
            kind: row.kind,
        })
    });
    let services = services.collect();
    let more_outages = outages.len().saturating_sub(MOST_OUTAGES);
    let outage = |alert: alerts::Model| {
        Some(Outage {
            service_name: names.get(alert.service_id.as_ref()?)?.clone(),
            rule: alert.rule,
            from: alert.opened_at,
            until: alert.closed_at,
        })
    };
    let outages = outages.into_iter().take(MOST_OUTAGES).filter_map(outage).collect();
    Ok(Json(Month { project_name, from, until, services, outages, more_outages }))
}

/// For each service on how many days it was checked, how often, and how often it did not answer.
async fn checks(
    db: &impl ConnectionTrait,
    ids: &[String],
    from: i64,
) -> Result<HashMap<String, (i64, i64, i64)>> {
    let rows: Vec<(String, i64, i64, i64)> = uptime_checks::Entity::find()
        .select_only()
        .column(uptime_checks::Column::ServiceId)
        .column_as(Expr::cust(format!("COUNT(DISTINCT at / {DAY_MS})")), "days")
        .column_as(Expr::cust("COUNT(*)"), "checks")
        .column_as(Expr::cust("COUNT(CASE WHEN ok THEN NULL ELSE 1 END)"), "failed")
        .filter(uptime_checks::Column::ServiceId.is_in(ids))
        .filter(uptime_checks::Column::At.gte(from))
        .group_by(uptime_checks::Column::ServiceId)
        .into_tuple()
        .all(db)
        .await?;
    // The first and the last day are both counted in part.
    let found =
        |(id, days, all, failed): (String, i64, i64, i64)| (id, (days.min(DAYS), all, failed));
    Ok(rows.into_iter().map(found).collect())
}

/// How many visitors and views each service had.
async fn visits(
    db: &impl ConnectionTrait,
    ids: &[String],
    from: i64,
) -> Result<HashMap<(String, String), i64>> {
    let rows = visitor_counts::Entity::find()
        .filter(visitor_counts::Column::ServiceId.is_in(ids))
        .filter(visitor_counts::Column::Kind.is_in([VISITORS, VIEWS]))
        .filter(visitor_counts::Column::Day.gt(from.div_euclid(DAY_MS)))
        .all(db)
        .await?;
    let mut sums = HashMap::new();
    for row in rows {
        *sums.entry((row.service_id, row.kind)).or_default() += row.count;
    }
    Ok(sums)
}
