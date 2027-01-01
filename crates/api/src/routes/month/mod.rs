//! What happened in a project in the last 30 days, on one page that can be printed for a customer.
//! It only reads what other parts saved. Uptime checks are kept for as long, so there is no older
//! month.

use std::{collections::HashMap, time::Duration};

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
        ColumnTrait, Condition, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
        QueryOrder, QuerySelect, sea_query::Expr,
    },
};
use serde::Serialize;
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    time::timeout,
};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Places, Routes};

const DAYS: i64 = 30;
/// More do not fit on a page that somebody reads.
const MOST_OUTAGES: u64 = 50;
/// What a customer calls an outage. Other alerts are for the team.
const OUTAGES: [&str; 2] = ["site.down", "app.crashing"];

/// It reads many numbers, so only one at a time.
static ONE: Semaphore = Semaphore::const_new(1);
/// Who waits longer is told to try again, so that a large project does not hold up everybody.
const LONGEST_WAIT: Duration = Duration::from_secs(10);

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

    let _turn = turn(&ONE, LONGEST_WAIT).await?;
    let checks = checks(state.cx.db.usage(), &ids, from).await?;
    let visits = visits(state.cx.db.usage(), &ids, from).await?;
    let on = request_logs::all_on(db).await?;
    let mut deploys_of: HashMap<String, Vec<Deploy>> = HashMap::new();
    for (id, service_id, state, live_at) in deploys(db, &ids, from).await? {
        deploys_of.entry(service_id).or_default().push((id, state, live_at));
    }
    let mut backups_of: HashMap<String, Vec<Backup>> = HashMap::new();
    for (id, service_id, state, verify_result) in backups(db, &ids, from).await? {
        backups_of.entry(service_id).or_default().push((id, state, verify_result));
    }
    let outages = alerts::Entity::find()
        .filter(alerts::Column::ServiceId.is_in(&ids))
        .filter(alerts::Column::Rule.is_in(OUTAGES))
        .filter(
            Condition::any()
                .add(alerts::Column::ClosedAt.is_null())
                .add(alerts::Column::ClosedAt.gte(from)),
        );
    let newest = outages.clone().order_by_desc(alerts::Column::OpenedAt).limit(MOST_OUTAGES + 1);
    let newest = newest.all(db).await?;
    // One that goes up and down all day has thousands.
    let more_outages = match newest.len() as u64 > MOST_OUTAGES {
        true => outages.count(db).await?.saturating_sub(MOST_OUTAGES) as usize,
        false => 0,
    };

    let names: HashMap<_, _> = rows.iter().map(|row| (row.id.clone(), row.name.clone())).collect();
    let services = rows.into_iter().filter_map(|row| {
        let place = places.get(&row.environment_id)?;
        let (days, all, failed) = checks.get(&row.id).copied().unwrap_or_default();
        let deploys = deploys_of.remove(&row.id).unwrap_or_default();
        let went_live = |(.., live_at): &&Deploy| live_at.is_some_and(|at| at >= from);
        // One that failed before it began has no other time than the one in its ID.
        let failed_now = |(id, state, _): &&Deploy| {
            *state == DeployState::Failed && created_at_ms(id).is_some_and(|at| at >= from)
        };
        let backups = backups_of.remove(&row.id).unwrap_or_default();
        let (broken, rest): (Vec<_>, Vec<_>) = backups
            .into_iter()
            .partition(|(_, state, broken)| *state == BackupState::Failed || broken.is_some());
        let worked = || rest.iter().filter(|(_, state, _)| *state == BackupState::Done);
        let counted = |kind: &str| {
            let sum = visits.get(&(row.id.clone(), kind.to_owned())).copied();
            sum.or_else(|| on.contains(&row.id).then_some(0))
        };
        Some(MonthOfService {
            environment_name: place.environment.name.clone(),
            uptime: (all > 0).then(|| ((all - failed) * 10_000 / all) as f64 / 100.0),
            checked_days: days,
            deploys: deploys.iter().filter(went_live).count(),
            failed_deploys: deploys.iter().filter(failed_now).count(),
            backups: worked().count(),
            failed_backups: broken.len(),
            last_backup_at: worked().filter_map(|(id, ..)| created_at_ms(id)).max(),
            visitors: counted(VISITORS),
            views: counted(VIEWS),
            id: row.id,
            name: row.name,
            kind: row.kind,
        })
    });
    let services = services.collect();
    let outage = |alert: alerts::Model| {
        Some(Outage {
            service_name: names.get(alert.service_id.as_ref()?)?.clone(),
            rule: alert.rule,
            from: alert.opened_at,
            until: alert.closed_at,
        })
    };
    let outages = newest.into_iter().take(MOST_OUTAGES as usize).filter_map(outage).collect();
    Ok(Json(Month { project_name, from, until, services, outages, more_outages }))
}

/// Waits for the place, but not for ever.
async fn turn(places: &Semaphore, longest: Duration) -> Result<SemaphorePermit<'_>> {
    let busy = |_| Error::conflict("Podnest is busy right now. Please try again in a moment.");
    timeout(longest, places.acquire()).await.map_err(busy)?.internal()
}

/// The smallest ID of this moment. IDs begin with their time, so the database can compare them.
fn first_id(prefix: &str, at_ms: i64) -> String {
    const LETTERS: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let time = (0..10).rev().map(|at| LETTERS[(at_ms >> (at * 5)) as usize & 31] as char);
    format!("{prefix}_{}", time.collect::<String>())
}

/// ID, state and when it went live
type Deploy = (String, DeployState, Option<i64>);
/// ID, state and what is wrong with it
type Backup = (String, BackupState, Option<String>);

/// Those that began or went live since then. An old one goes live again when somebody goes back.
async fn deploys(
    db: &impl ConnectionTrait,
    ids: &[String],
    from: i64,
) -> Result<Vec<(String, String, DeployState, Option<i64>)>> {
    use deploys::Column::{Id, LiveAt, ServiceId, State};
    let since = Condition::any().add(Id.gte(first_id("dep", from))).add(LiveAt.gte(from));
    let rows = deploys::Entity::find()
        .select_only()
        .columns([Id, ServiceId, State, LiveAt])
        .filter(ServiceId.is_in(ids))
        .filter(since);
    Ok(rows.into_tuple().all(db).await?)
}

async fn backups(
    db: &impl ConnectionTrait,
    ids: &[String],
    from: i64,
) -> Result<Vec<(String, String, BackupState, Option<String>)>> {
    use backups::Column::{Id, Reason, ServiceId, State, VerifyResult};
    let rows = backups::Entity::find()
        .select_only()
        .columns([Id, ServiceId, State, VerifyResult])
        .filter(ServiceId.is_in(ids))
        .filter(Id.gte(first_id("bkp", from)))
        .filter(Reason.is_not_in([BackupReason::BeforeRestore, BackupReason::Upload]));
    Ok(rows.into_tuple().all(db).await?)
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

#[cfg(test)]
mod tests {
    use podnest_core::new_id;

    use super::*;

    #[test]
    fn the_first_id_of_a_moment_comes_before_all_others_of_it() {
        let id = new_id("dep");
        let at = created_at_ms(&id).unwrap();
        assert!(first_id("dep", at) < id);
        assert!(id < first_id("dep", at + 1));
    }

    #[tokio::test]
    async fn who_waits_too_long_is_told_to_try_again() {
        let places = Semaphore::new(1);
        let first = turn(&places, Duration::from_millis(20)).await.unwrap();
        assert!(matches!(
            turn(&places, Duration::from_millis(20)).await,
            Err(Error::Conflict { .. })
        ));
        drop(first);
        drop(turn(&places, Duration::from_millis(20)).await.unwrap());
    }
}
