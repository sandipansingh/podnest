//! Apps that nobody visits any more, and apps with a far higher memory limit than they need. It only
//! reads what monitoring and the visitor counts saved.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use axum::{Json, extract::State};
use podnest_actions::areas::{
    app_sleep::asleep_apps,
    deploys::stopped_apps,
    request_logs::{self, DAY_MS, REQUESTS, VIEWS},
    services::Reach,
    spread,
};
use podnest_core::{Error, OrInternal, Result, created_at_ms};
use podnest_db::{
    entities::{deploys, services, settings, usage_samples, visitor_counts},
    kinds::ServiceKind,
    sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        sea_query::Expr,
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

/// Usage numbers are kept for as long.
const DAYS: i64 = 30;
/// Shorter than this says too little.
const LEAST_DAYS_MEMORY: i64 = 7;
const LEAST_DAYS_VISITORS: i64 = 14;
/// Podnest measures once a minute. With fewer than half of these, it did not watch long enough.
const LEAST_SAMPLES: i64 = LEAST_DAYS_MEMORY * 24 * 60 / 2;
/// A smaller difference is not worth a new deploy.
const LEAST_MB: i64 = 128;
const MB: i64 = 1024 * 1024;

/// It reads many numbers, so only one at a time.
static ONE: Semaphore = Semaphore::const_new(1);
/// Who waits longer is told to try again, so that a large team does not hold up everybody.
const LONGEST_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Serialize, ToSchema)]
pub struct RoomToSave {
    /// Only those with something to change. Those that use the most memory for nobody come first
    pub apps: Vec<RoomyApp>,
    /// How many apps run
    pub running: usize,
    /// How many of them were measured for at least 7 days
    pub measured: usize,
    /// How many of them counted their visitors for at least 14 days
    pub counted: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RoomyApp {
    pub id: String,
    pub name: String,
    pub project_id: String,
    pub project_name: String,
    pub environment_name: String,
    pub unvisited: Option<Unvisited>,
    pub memory: Option<MemoryRoom>,
}

/// No person opened a page of it
#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Unvisited {
    /// For how many days nobody did, 30 at most
    pub days: i64,
    /// What programs asked for in this time, such as search engines or the users of an API
    pub requests: i64,
    /// What it uses on average. Empty while monitoring is off
    pub memory_bytes: Option<i64>,
}

/// Its limit is at least twice as high as it needs
#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct MemoryRoom {
    pub limit_mb: i64,
    /// The most in any measurement of these days
    pub most_mb: i64,
    /// Half as much again as the most, rounded up
    pub enough_mb: i64,
    /// How long it was measured
    pub days: i64,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

/// Apps that nobody visits, or that need less memory than they may use
///
/// Nothing is changed by itself. An app counts as not visited only if its visitor counts are on, and
/// if it had no new version in the last 14 days.
#[utoipa::path(get, path = "/room-to-save", operation_id = "read_room_to_save",
    responses((status = 200, body = RoomToSave)))]
async fn read(State(state): State<AppState>, caller: Caller) -> Answer<RoomToSave> {
    let db = state.cx.db.read();
    let now = state.cx.clock.now_ms();
    let places = Places::load(db, &caller.access).await?;
    let readable = places.with(&caller.access, "services.read", "service");
    let mut ids = places.with(&caller.access, "usage.read", "service");
    ids.retain(|id| readable.contains(id));
    let mut apps = services::Entity::find()
        .filter(services::Column::EnvironmentId.is_in(ids))
        .filter(services::Column::Kind.eq(ServiceKind::App))
        .filter(services::Column::LiveDeployId.is_not_null())
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Name)
        .all(db)
        .await?;
    let (stopped, asleep) = (stopped_apps(db).await?, asleep_apps(db).await?);
    apps.retain(|app| !stopped.contains(&app.id) && !asleep.contains(&app.id));

    let _turn = turn(&ONE, LONGEST_WAIT).await?;
    let of: Vec<_> = apps.iter().map(|app| app.id.clone()).collect();
    let used = used(state.cx.db.usage(), &of, now).await?;
    let on = counted_since(db).await?;
    let counts = counts(state.cx.db.usage(), &of, now).await?;
    let live = deploys::Entity::find()
        .filter(deploys::Column::Id.is_in(apps.iter().filter_map(|app| app.live_deploy_id.clone())))
        .all(db)
        .await?;
    let live: HashMap<_, _> =
        live.into_iter().map(|row| (row.service_id, row.live_at.unwrap_or(now))).collect();
    let spread: HashSet<_> = spread::all(db).await?.into_iter().map(|(id, _)| id).collect();

    let mut found = RoomToSave { apps: Vec::new(), running: apps.len(), measured: 0, counted: 0 };
    for app in apps {
        let Some(place) = places.get(&app.environment_id) else { continue };
        let used = used.get(&app.id);
        let enough = used.filter(|used| used.is_enough());
        found.measured += usize::from(enough.is_some());
        let of_memory = |key: &str| app.settings.0[key].as_i64();
        // With several copies, the numbers are those of all together.
        let single = of_memory("copies").unwrap_or(1) == 1
            && of_memory("most_copies").unwrap_or(1) == 1
            && !spread.contains(&app.id);
        let memory = enough
            .filter(|_| single)
            .and_then(|used| memory_room(of_memory("memory_mb")?, used.most, used.days()));

        let days = on.get(&app.id).map(|since| (now - since) / DAY_MS);
        let days = days.filter(|days| *days >= LEAST_DAYS_VISITORS);
        found.counted += usize::from(days.is_some());
        let settled = live.get(&app.id).is_some_and(|at| now - at >= LEAST_DAYS_VISITORS * DAY_MS);
        let unvisited =
            days.filter(|_| settled && Reach::of(&app) == Reach::Public).and_then(|days| {
                let days = days.min(DAYS);
                let first = now.div_euclid(DAY_MS) - days;
                let sum = |kind: &str| {
                    let of = counts.get(&app.id).into_iter().flatten();
                    of.filter(|(of, day, _)| of == kind && *day >= first).map(|(.., n)| n).sum()
                };
                let (views, requests): (i64, i64) = (sum(VIEWS), sum(REQUESTS));
                let memory_bytes = used.map(|used| used.average);
                (views == 0).then_some(Unvisited { days, requests, memory_bytes })
            });
        if unvisited.is_some() || memory.is_some() {
            found.apps.push(RoomyApp {
                id: app.id,
                name: app.name,
                project_id: place.project.id.clone(),
                project_name: place.project.name.clone(),
                environment_name: place.environment.name.clone(),
                unvisited,
                memory,
            });
        }
    }
    found.apps.sort_by_key(|app| {
        let wasted = app.unvisited.as_ref().map(|one| one.memory_bytes.unwrap_or_default());
        let spare = app.memory.as_ref().map(|one| one.limit_mb - one.enough_mb);
        std::cmp::Reverse((wasted, spare))
    });
    Ok(Json(found))
}

/// `None` if the limit fits.
fn memory_room(limit_mb: i64, most_bytes: i64, days: i64) -> Option<MemoryRoom> {
    // It is measured once a minute, so a short peak in between can be higher.
    let needs = most_bytes * 3 / 2;
    let steps = (6..).flat_map(|power| [1 << power, 3 << (power - 1)]);
    let enough_mb = steps.into_iter().find(|mb| mb * MB >= needs)?;
    (enough_mb * 2 <= limit_mb && limit_mb - enough_mb >= LEAST_MB).then(|| MemoryRoom {
        limit_mb,
        most_mb: (most_bytes + MB - 1) / MB,
        enough_mb,
        days,
    })
}

struct Used {
    first: i64,
    last: i64,
    samples: i64,
    most: i64,
    average: i64,
}

impl Used {
    fn days(&self) -> i64 {
        (self.last - self.first + DAY_MS / 2) / DAY_MS
    }

    fn is_enough(&self) -> bool {
        self.days() >= LEAST_DAYS_MEMORY && self.samples >= LEAST_SAMPLES
    }
}

async fn used(
    db: &impl ConnectionTrait,
    ids: &[String],
    now: i64,
) -> Result<HashMap<String, Used>> {
    use usage_samples::Column::{At, MemoryBytes, ServiceId};
    let rows: Vec<(String, i64, i64, i64, i64, i64)> = usage_samples::Entity::find()
        .select_only()
        .column(ServiceId)
        .column_as(At.min(), "first")
        .column_as(At.max(), "last")
        .column_as(Expr::cust("COUNT(*)"), "samples")
        .column_as(MemoryBytes.max(), "most")
        .column_as(Expr::cust("CAST(AVG(memory_bytes) AS BIGINT)"), "average")
        .filter(ServiceId.is_in(ids))
        .filter(At.gte(now - DAYS * DAY_MS))
        .group_by(ServiceId)
        .into_tuple()
        .all(db)
        .await?;
    let used = |(id, first, last, samples, most, average)| {
        (id, Used { first, last, samples, most, average })
    };
    Ok(rows.into_iter().map(used).collect())
}

/// Since when the visitors of each app are counted. Switching it off and on starts again.
async fn counted_since(db: &impl ConnectionTrait) -> Result<HashMap<String, i64>> {
    let all = request_logs::key("");
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(&all));
    let rows = rows.all(db).await?;
    let since = |row: settings::Model| {
        Some((row.key.strip_prefix(&all)?.to_owned(), created_at_ms(&row.id)?))
    };
    Ok(rows.into_iter().filter_map(since).collect())
}

/// For each app the kind, the day and how many.
async fn counts(
    db: &impl ConnectionTrait,
    ids: &[String],
    now: i64,
) -> Result<HashMap<String, Vec<(String, i64, i64)>>> {
    use visitor_counts::Column::{Count, Day, Kind, ServiceId};
    let rows: Vec<(String, String, i64, i64)> = visitor_counts::Entity::find()
        .select_only()
        .columns([ServiceId, Kind, Day, Count])
        .filter(ServiceId.is_in(ids))
        .filter(Kind.is_in([VIEWS, REQUESTS]))
        .filter(Day.gte(now.div_euclid(DAY_MS) - DAYS))
        .into_tuple()
        .all(db)
        .await?;
    let mut of: HashMap<_, Vec<_>> = HashMap::new();
    for (id, kind, day, count) in rows {
        of.entry(id).or_default().push((kind, day, count));
    }
    Ok(of)
}

/// Waits for the place, but not for ever.
async fn turn(places: &Semaphore, longest: Duration) -> Result<SemaphorePermit<'_>> {
    let busy = |_| Error::conflict("Podnest is busy right now. Please try again in a moment.");
    timeout(longest, places.acquire()).await.map_err(busy)?.internal()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_is_only_lowered_with_room_to_spare() {
        let enough =
            |limit, most_mb: i64| memory_room(limit, most_mb * MB, 30).map(|room| room.enough_mb);
        assert_eq!(enough(2048, 300), Some(512));
        assert_eq!(enough(512, 20), Some(64));
        assert_eq!(enough(512, 70), Some(128));
        assert_eq!(enough(1024, 200), Some(384));
        // Not worth it, or too close.
        assert_eq!(enough(128, 10), None);
        assert_eq!(enough(512, 200), None);
        assert_eq!(enough(512, 600), None);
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
