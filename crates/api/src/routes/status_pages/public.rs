//! What everyone on the internet sees of a status page that is on.
//!
//! Only what a person chose or typed goes out, and the numbers of the checks. Never add an ID, an
//! address, an error text or the name of a server here.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, LazyLock},
};

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Cx,
    areas::{
        app_sleep::asleep_apps,
        deploys::stopped_apps,
        services::{Found, Reach},
        status_pages::{self, NoteKind},
    },
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{teams, uptime_checks},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, sea_query::Expr},
};
use serde::Serialize;
use tokio::sync::{Mutex, Semaphore};
use utoipa::ToSchema;

use super::StatusNoteKind;
use crate::{ApiError, AppState};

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
/// Those that go on come first. Nobody reads more, and each one makes the answer longer.
const MOST_NOTES: usize = 30;

/// What visitors of a status page see
#[derive(Debug, Serialize, ToSchema)]
pub struct PublicStatus {
    pub name: String,
    pub about: String,
    pub state: PageState,
    pub apps: Vec<PublicApp>,
    /// Those that go on, and those of the last 30 days: at most 30. Those that go on first, then the newest
    pub notes: Vec<PublicNote>,
    /// When these numbers were read
    pub at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageState {
    /// Every app that is measured answers
    Up,
    /// Some apps do not answer
    PartlyDown,
    /// No app answers
    Down,
    /// The team wrote about a problem that is not over
    Problem,
    /// The team works on something as planned
    Work,
    /// No app is measured, or the checks of one stopped without a reason that Podnest knows
    NotMeasured,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppNow {
    Up,
    Down,
    /// Nobody checked it in the last minutes, so nobody knows
    NotMeasured,
    /// The team stopped it on purpose. This is no outage
    Stopped,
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
pub async fn read(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let body = answer(&state.cx, &id).await?.body;
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

/// All visitors get the same bytes, so slow ones cost no memory.
#[derive(Clone, Debug)]
pub(super) struct Answer {
    pub state: PageState,
    body: Bytes,
}

/// The finished answer, or nothing for a page that is off or does not exist.
pub(super) async fn answer(cx: &Cx, id: &str) -> Result<Answer> {
    let db = cx.db.read();
    // This is read every time, so that switching a page off counts at once.
    let page = status_pages::read(db, id).await?.filter(|page| page.on);
    let page = page.ok_or_else(|| Error::not_found("status page"))?;
    if teams::Entity::find_by_id(&page.team_id).one(db).await?.is_none() {
        return Err(Error::not_found("status page"));
    }
    let mut kept = slot(id, cx.clock.now_ms()).lock_owned().await;
    // The clock may have moved on while this waited, or may have been put back.
    let age = cx.clock.now_ms() - kept.at;
    let fresh = (0..SAME_MS).contains(&age);
    if let Some((of, answer)) = &kept.answer
        && fresh
        && *of == page
    {
        return Ok(answer.clone());
    }
    let cx = cx.clone();
    // On its own, so that it ends and is kept although the visitor may leave. Otherwise somebody
    // who always leaves early would make it start again and again.
    let work = tokio::spawn(async move {
        let chosen = page.apps.iter().map(|app| &app.service_id);
        if !(fresh && kept.chosen.iter().eq(chosen)) {
            let _place = COUNTS.acquire().await.internal()?;
            refresh(&cx, &page, &mut kept).await?;
        }
        let shown = shown(&page, &kept.apps, kept.at, cx.clock.now_ms());
        let body = Bytes::from(serde_json::to_vec(&shown).internal()?);
        let answer = Answer { state: shown.state, body };
        kept.answer = Some((page, answer.clone()));
        Ok(answer)
    });
    work.await.internal()?
}

/// What visitors may see of a page and its numbers.
fn shown(
    page: &status_pages::StatusPage,
    numbers: &HashMap<String, Numbers>,
    at: i64,
    now: i64,
) -> PublicStatus {
    let apps: Vec<PublicApp> = page
        .apps
        .iter()
        .filter_map(|app| {
            let numbers = numbers.get(&app.service_id)?;
            Some(PublicApp {
                name: app.name.clone(),
                state: numbers.state,
                uptime: uptime(&numbers.days),
                days: numbers.days.clone(),
            })
        })
        .collect();
    let goes_on = |note: &status_pages::Note| note.kind != NoteKind::Info && note.over_at.is_none();
    let open = |kind| page.notes.iter().any(|note| note.kind == kind && goes_on(note));
    let lost = page.apps.iter().any(|app| numbers.get(&app.service_id).is_some_and(|n| n.lost));
    let state = page_state(&apps, lost, open(NoteKind::Problem), open(NoteKind::Work));
    let since = now - DAYS * DAY_MS;
    let recent = |note: &&status_pages::Note| note.over_at.unwrap_or(note.at) >= since;
    let (going_on, over): (Vec<_>, Vec<_>) = page.notes.iter().partition(|note| goes_on(note));
    let notes = going_on
        .into_iter()
        .chain(over.into_iter().filter(recent))
        .take(MOST_NOTES)
        .map(|note| PublicNote {
            kind: note.kind.into(),
            title: note.title.clone(),
            text: note.text.clone(),
            at: note.at,
            over_at: note.over_at,
        })
        .collect();
    PublicStatus { name: page.name.clone(), about: page.about.clone(), state, apps, notes, at }
}

/// `lost`: an app that was measured is not any more, such as on a server that is offline. Then
/// nobody may say that everything works.
fn page_state(apps: &[PublicApp], lost: bool, problem: bool, work: bool) -> PageState {
    let count = |state| apps.iter().filter(|app| app.state == state).count();
    let down = count(AppNow::Down);
    if down > 0 {
        return if down == apps.len() { PageState::Down } else { PageState::PartlyDown };
    }
    if problem {
        PageState::Problem
    } else if work {
        PageState::Work
    } else if lost || count(AppNow::Up) == 0 {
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
    /// It was measured, visitors should reach it, and there are no checks any more.
    lost: bool,
    days: Vec<PublicDay>,
}

/// The numbers of one page, and the answer made of them.
#[derive(Default)]
struct Kept {
    /// The apps that were chosen when the numbers were read.
    chosen: Vec<String>,
    at: i64,
    apps: HashMap<String, Numbers>,
    answer: Option<(status_pages::StatusPage, Answer)>,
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

/// Counting for many pages at the same time must leave the database free for everything else.
static COUNTS: Semaphore = Semaphore::const_new(2);

/// While the numbers of a page are read, its other visitors wait here for the same answer.
fn slot(id: &str, now: i64) -> Arc<Mutex<Kept>> {
    let mut pages = PAGES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    pages.retain(|_, slot| (now - slot.used_at).abs() < KEEP_MS);
    let slot =
        pages.entry(id.to_owned()).or_insert_with(|| Slot { used_at: now, kept: Arc::default() });
    slot.used_at = now;
    slot.kept.clone()
}

/// Reads the numbers of the apps that still belong to the team.
async fn refresh(cx: &Cx, page: &status_pages::StatusPage, kept: &mut Kept) -> Result<()> {
    let now = cx.clock.now_ms();
    let today = now / DAY_MS;
    let mut ids = Vec::new();
    let stopped = stopped_apps(cx.db.read()).await?;
    // One that sleeps answers as soon as somebody visits, and a check would wake it.
    let asleep = asleep_apps(cx.db.read()).await?;
    let mut off = HashSet::new();
    let mut unchecked = HashSet::new();
    for app in &page.apps {
        match Found::find_active(cx.db.read(), &app.service_id).await {
            // One that moved to another team is not this team's to show.
            Ok(found) if found.place.project.team_id == page.team_id => {
                let (id, service) = (&app.service_id, &found.service);
                ids.push(id.clone());
                // Those that are no app keep it in their settings.
                if stopped.contains(id) || service.settings.0["stopped"] == true {
                    off.insert(id.clone());
                }
                if asleep.contains(id) || Reach::of(service) != Reach::Public {
                    unchecked.insert(id.clone());
                }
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
            _ if off.contains(&id) => AppNow::Stopped,
            Some(true) => AppNow::Up,
            Some(false) => AppNow::Down,
            None => AppNow::NotMeasured,
        };
        let days: Vec<_> = (today - DAYS + 1..=today).map(day).collect();
        let lost = state == AppNow::NotMeasured
            && !unchecked.contains(&id)
            && days.iter().any(|day| day.checks > 0);
        apps.insert(id, Numbers { state, lost, days });
    }
    kept.chosen = page.apps.iter().map(|app| app.service_id.clone()).collect();
    kept.apps = apps;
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

#[cfg(test)]
mod tests {
    use podnest_actions::{
        Outcome,
        areas::status_pages::{ChangeStatusPage, CreateStatusPage},
        run,
        testing::Team,
    };
    use podnest_db::testing::both;

    use super::*;

    /// A page that is on.
    async fn page(cx: &Cx, team: &Team) -> String {
        let new = CreateStatusPage::new(&team.id, "My Shop").unwrap();
        let Outcome::Done { value, .. } = run(cx, &team.owner, new).await.unwrap() else {
            panic!("it waits for approval");
        };
        let id = value.id;
        let on = ChangeStatusPage { id: id.clone(), on: Some(true), ..Default::default() };
        run(cx, &team.owner, on).await.unwrap();
        id
    }

    #[tokio::test]
    async fn counting_goes_on_when_the_visitor_leaves_and_all_get_the_same_answer() {
        both(|db| async move {
            let (cx, team) = Team::new(db).await;
            let id = page(&cx, &team).await;
            // Nothing can be counted yet, so the visitor leaves in the middle.
            let busy = COUNTS.acquire_many(2).await.unwrap();
            let kept = slot(&id, cx.clock.now_ms());
            let visit = tokio::spawn({
                let (cx, id) = (cx.clone(), id.clone());
                async move { answer(&cx, &id).await }
            });
            while kept.try_lock().is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            visit.abort();
            assert!(visit.await.unwrap_err().is_cancelled());
            drop(busy);

            let kept = kept.lock().await;
            let first = kept.answer.as_ref().expect("the answer was kept").1.body.clone();
            drop(kept);
            let second = answer(&cx, &id).await.unwrap().body;
            let third = answer(&cx, &id).await.unwrap().body;
            assert_eq!(first.as_ptr(), second.as_ptr());
            assert_eq!(second.as_ptr(), third.as_ptr());
        })
        .await;
    }
}
