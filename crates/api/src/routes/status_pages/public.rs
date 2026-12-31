//! What everyone on the internet sees of a status page that is on.
//!
//! Only what a person chose or typed goes out, and the numbers of the checks. Never add an ID, an
//! address, an error text or the name of a server here.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, LazyLock},
};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Cx,
    areas::{
        services::Found,
        status_pages::{self, NoteKind},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{teams, uptime_checks},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, sea_query::Expr},
};
use serde::Serialize;
use tokio::sync::Mutex;
use utoipa::ToSchema;

use super::StatusNoteKind;
use crate::{Answer, AppState};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Checks are kept for as long.
const DAYS: i64 = 30;
/// Sites are checked once a minute. Without a newer check, nobody knows how an app is.
const NEWEST_MS: i64 = 3 * 60 * 1000;
/// How long visitors get the same numbers, so that many of them cost no more than one. A failed
/// check has to show within two minutes, and it can take one until the check itself.
const SAME_MS: i64 = 30 * 1000;
/// Numbers of a page that nobody opened for this long are dropped when another one is opened.
const KEEP_MS: i64 = 10 * 60 * 1000;

/// What visitors of a status page see
#[derive(Debug, Serialize, ToSchema)]
pub struct PublicStatus {
    pub name: String,
    pub about: String,
    pub state: PageState,
    pub apps: Vec<PublicApp>,
    /// Those that go on, and those of the last 30 days. The newest first
    pub notes: Vec<PublicNote>,
    /// When these numbers were read
    pub at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageState {
    /// Every app answers
    Up,
    /// Some apps do not answer
    PartlyDown,
    /// No app answers
    Down,
    /// The team wrote about a problem that is not over
    Problem,
    /// The team works on something as planned
    Work,
    /// At least one app was not checked in the last minutes
    NotMeasured,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppNow {
    Up,
    Down,
    /// Nobody checked it in the last minutes, so nobody knows
    NotMeasured,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PublicApp {
    pub name: String,
    pub state: AppNow,
    /// Percent of the checks that got an answer, rounded down. Empty without any check
    pub uptime: Option<f64>,
    /// The last 30 days until today, the oldest first
    pub days: Vec<PublicDay>,
}

/// From midnight to midnight UTC. Sites are checked once a minute
#[derive(Clone, Copy, Debug, Default, Serialize, ToSchema)]
pub struct PublicDay {
    pub at: i64,
    /// How many checks there were. 0 means that nobody knows how the app was
    pub checks: i64,
    pub failed: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PublicNote {
    pub kind: StatusNoteKind,
    pub title: String,
    pub text: String,
    pub at: i64,
    /// Empty while the problem or the work goes on
    pub over_at: Option<i64>,
}

/// What everyone can see of a status page
///
/// This needs no session. A page that is off gets the same answer as one that does not exist.
#[utoipa::path(get, path = "/status/{id}", operation_id = "read_public_status",
    params(("id" = String, Path)), responses((status = 200, body = PublicStatus)))]
pub async fn read(State(state): State<AppState>, Path(id): Path<String>) -> Answer<PublicStatus> {
    let db = state.cx.db.read();
    // This is read every time, so that switching a page off counts at once.
    let page = status_pages::read(db, &id).await?.filter(|page| page.on);
    let page = page.ok_or_else(|| Error::not_found("status page"))?;
    if teams::Entity::find_by_id(&page.team_id).one(db).await?.is_none() {
        return Err(Error::not_found("status page").into());
    }

    let (at, measured) = measured(&state.cx, &id, &page).await?;
    let apps: Vec<PublicApp> = page
        .apps
        .into_iter()
        .filter_map(|app| {
            let numbers = measured.get(&app.service_id)?;
            Some(PublicApp {
                name: app.name,
                state: numbers.state,
                uptime: uptime(&numbers.days),
                days: numbers.days.clone(),
            })
        })
        .collect();
    let since = state.cx.clock.now_ms() - DAYS * DAY_MS;
    let goes_on = |note: &status_pages::Note| note.kind != NoteKind::Info && note.over_at.is_none();
    let open = |kind| page.notes.iter().any(|note| note.kind == kind && note.over_at.is_none());
    let state = page_state(&apps, open(NoteKind::Problem), open(NoteKind::Work));
    let notes = page
        .notes
        .into_iter()
        .filter(|note| goes_on(note) || note.over_at.unwrap_or(note.at) >= since)
        .map(|note| PublicNote {
            kind: note.kind.into(),
            title: note.title,
            text: note.text,
            at: note.at,
            over_at: note.over_at,
        })
        .collect();
    Ok(Json(PublicStatus { name: page.name, about: page.about, state, apps, notes, at }))
}

fn page_state(apps: &[PublicApp], problem: bool, work: bool) -> PageState {
    let count = |state| apps.iter().filter(|app| app.state == state).count();
    let down = count(AppNow::Down);
    if down > 0 {
        return if down == apps.len() { PageState::Down } else { PageState::PartlyDown };
    }
    if problem {
        PageState::Problem
    } else if work {
        PageState::Work
    } else if apps.is_empty() || count(AppNow::NotMeasured) > 0 {
        PageState::NotMeasured
    } else {
        PageState::Up
    }
}

/// Rounded down to two digits, so that 100 means that not one check failed.
fn uptime(days: &[PublicDay]) -> Option<f64> {
    let checks: i64 = days.iter().map(|day| day.checks).sum();
    let failed: i64 = days.iter().map(|day| day.failed).sum();
    (checks > 0).then(|| ((checks - failed) * 10_000 / checks) as f64 / 100.0)
}

#[derive(Clone)]
struct Numbers {
    state: AppNow,
    days: Vec<PublicDay>,
}

type OfApps = Arc<HashMap<String, Numbers>>;

/// The numbers of one page.
#[derive(Default)]
struct Kept {
    /// The apps that were chosen when the numbers were read.
    chosen: Vec<String>,
    at: i64,
    apps: OfApps,
    /// Days that are over do not change any more, so only today is counted again.
    past: HashMap<String, BTreeMap<i64, PublicDay>>,
    past_until: i64,
}

struct Slot {
    used_at: i64,
    kept: Arc<Mutex<Kept>>,
}

/// Holds only pages that are on and that somebody opened.
static PAGES: LazyLock<std::sync::Mutex<HashMap<String, Slot>>> = LazyLock::new(Default::default);

/// The numbers of the apps that still belong to the team, and when they were read. While one
/// visitor's request reads them, the others wait for its answer.
async fn measured(cx: &Cx, id: &str, page: &status_pages::StatusPage) -> Result<(i64, OfApps)> {
    let now = cx.clock.now_ms();
    let kept = {
        let mut pages = PAGES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        pages.retain(|_, slot| (now - slot.used_at).abs() < KEEP_MS);
        let slot = pages
            .entry(id.to_owned())
            .or_insert_with(|| Slot { used_at: now, kept: Arc::default() });
        slot.used_at = now;
        slot.kept.clone()
    };
    let mut kept = kept.lock().await;
    let chosen = || page.apps.iter().map(|app| &app.service_id);
    // The clock may have moved on while this waited, or may have been put back.
    let age = cx.clock.now_ms() - kept.at;
    let same = (0..SAME_MS).contains(&age) && kept.chosen.iter().eq(chosen());
    if !same {
        refresh(cx, page, &mut kept).await?;
    }
    Ok((kept.at, kept.apps.clone()))
}

async fn refresh(cx: &Cx, page: &status_pages::StatusPage, kept: &mut Kept) -> Result<()> {
    let now = cx.clock.now_ms();
    let today = now / DAY_MS;
    let mut ids = Vec::new();
    for app in &page.apps {
        match Found::find_active(cx.db.read(), &app.service_id).await {
            // One that moved to another team is not this team's to show.
            Ok(found) if found.place.project.team_id == page.team_id => {
                ids.push(app.service_id.clone());
            }
            Ok(_) | Err(Error::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    let same_past = kept.past_until == today && ids.iter().all(|id| kept.past.contains_key(id));
    if !same_past {
        kept.past = count(cx, &ids, today - DAYS + 1, today).await?;
        kept.past_until = today;
    }
    let mut now_today = count(cx, &ids, today, today + 1).await?;
    let newest = uptime_checks::Entity::find()
        .filter(uptime_checks::Column::ServiceId.is_in(&ids))
        .filter(uptime_checks::Column::At.gt(now - NEWEST_MS))
        .order_by_asc(uptime_checks::Column::At)
        .all(cx.db.usage())
        .await?;
    let newest: HashMap<_, _> =
        newest.into_iter().map(|check| (check.service_id, check.ok)).collect();

    let mut apps = HashMap::new();
    for id in ids {
        let mut days = kept.past.get(&id).cloned().unwrap_or_default();
        days.extend(now_today.remove(&id).unwrap_or_default());
        let day = |day: i64| {
            let empty = PublicDay { at: day * DAY_MS, ..Default::default() };
            days.get(&day).copied().unwrap_or(empty)
        };
        let state = match newest.get(&id) {
            Some(true) => AppNow::Up,
            Some(false) => AppNow::Down,
            None => AppNow::NotMeasured,
        };
        let days = (today - DAYS + 1..=today).map(day).collect();
        apps.insert(id, Numbers { state, days });
    }
    kept.chosen = page.apps.iter().map(|app| app.service_id.clone()).collect();
    kept.apps = Arc::new(apps);
    kept.at = now;
    Ok(())
}

/// The checks of each day from `first` until before `end`. Every app has an entry, also without
/// any check.
async fn count(
    cx: &Cx,
    ids: &[String],
    first: i64,
    end: i64,
) -> Result<HashMap<String, BTreeMap<i64, PublicDay>>> {
    let mut apps: HashMap<String, BTreeMap<i64, PublicDay>> =
        ids.iter().map(|id| (id.clone(), BTreeMap::new())).collect();
    let day = || Expr::cust(format!("at / {DAY_MS}"));
    let rows: Vec<(String, i64, i64, i64)> = uptime_checks::Entity::find()
        .select_only()
        .column(uptime_checks::Column::ServiceId)
        .column_as(day(), "day")
        .column_as(Expr::cust("COUNT(*)"), "checks")
        .column_as(Expr::cust("COUNT(CASE WHEN ok THEN NULL ELSE 1 END)"), "failed")
        .filter(uptime_checks::Column::ServiceId.is_in(ids))
        .filter(uptime_checks::Column::At.gte(first * DAY_MS))
        .filter(uptime_checks::Column::At.lt(end * DAY_MS))
        .group_by(uptime_checks::Column::ServiceId)
        .group_by(day())
        .into_tuple()
        .all(cx.db.usage())
        .await?;
    for (id, day, checks, failed) in rows {
        let days = apps.entry(id).or_default();
        days.insert(day, PublicDay { at: day * DAY_MS, checks, failed });
    }
    Ok(apps)
}
