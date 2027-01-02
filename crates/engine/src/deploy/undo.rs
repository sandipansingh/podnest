//! Watches the visitors of a new version for a while, and goes back by itself if clearly more of
//! them get server errors than before. Only for apps where a person switched it on.
//!
//! It never moves a database back, so it does not go back either if the new version changed the
//! database's structure. Then it only tells the team. It cannot see a database outside Podnest.

use std::collections::BTreeMap;

use anyhow::Context;
use podnest_actions::{
    Actor,
    areas::{
        backups::is_going_back,
        deploys::{AFTER_FAILED, UNDO, UndoDeploy, can_open, is_stopped, switch_group},
        environments::Place,
        moves::is_moving,
        request_logs,
        services::{AppSettings, Found},
    },
    run,
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{deploys, jobs, request_logs as requests},
    kinds::{DeployState, JobState, ServiceKind},
    queue::{Job, JobKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, Condition, EntityTrait, ExprTrait, QueryFilter, QueryOrder,
        QuerySelect, sea_query::Expr,
    },
};
use podnest_integrations::notifications::Level;

use super::{
    alert, find, log, rollback, sleep_later,
    switch::{self, Who},
};
use crate::{
    Engine,
    backups::with_deploy::keeps_from_undo,
    spread,
    work::{Every, Handler},
};

const MINUTE_MS: i64 = 60_000;
/// How long a new version is watched.
const WATCH_MS: i64 = 10 * MINUTE_MS;
/// How far back the version before counts.
const BEFORE_MS: i64 = 60 * MINUTE_MS;
/// Requests are counted in slots of this length, to tell a jump that stays from one bad moment.
const SLOT_MS: i64 = 15_000;

/// Fewer than this say nothing.
const LEAST_REQUESTS: i64 = 20;
const LEAST_ERRORS: i64 = 10;
/// In how many slots there must be errors.
const LEAST_SLOTS: usize = 4;
/// The last errors must be from the last minute, or else it is over.
const STILL_MS: i64 = MINUTE_MS;
/// Of 100 requests.
const LEAST_PERCENT: i64 = 5;
const TIMES_AS_MANY: f64 = 3.0;
/// How sure each of the two rates must be (99%). The question is asked many times in 10 minutes, so
/// the ranges may not even touch.
const SURE: f64 = 2.58;

inventory::submit! {
    Every {
        name: "undo",
        seconds: 20,
        run: |engine| Box::pin(async move { watch(&engine).await }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: UNDO,
        run: |engine, job, _| Box::pin(async move { go_back(&engine, &job).await }),
    }
}

/// How many visitors got server errors.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Count {
    requests: i64,
    errors: i64,
}

impl Count {
    fn rate(self) -> f64 {
        if self.requests == 0 { 0.0 } else { self.errors as f64 / self.requests as f64 }
    }

    /// Where the real rate lies, as far as so few requests can tell (Wilson score interval).
    fn range(self) -> (f64, f64) {
        if self.requests == 0 {
            return (0.0, 1.0);
        }
        let (n, rate, z2) = (self.requests as f64, self.rate(), SURE * SURE);
        let middle = rate + z2 / (2.0 * n);
        let around = SURE * (rate * (1.0 - rate) / n + z2 / (4.0 * n * n)).sqrt();
        let all = 1.0 + z2 / n;
        ((middle - around) / all, (middle + around) / all)
    }
}

/// The requests of one version, by the number of their slot.
type Slots = BTreeMap<i64, Count>;

fn sum(slots: &Slots) -> Count {
    slots.values().fold(Count::default(), |all, slot| Count {
        requests: all.requests + slot.requests,
        errors: all.errors + slot.errors,
    })
}

/// Whether the new version clearly gives more server errors than the one before.
fn is_worse(old: &Slots, new: &Slots, now_ms: i64) -> bool {
    let broken: Vec<_> = new.iter().filter(|(_, slot)| slot.errors > 0).collect();
    let goes_on = broken.last().is_some_and(|(slot, _)| (*slot + 1) * SLOT_MS > now_ms - STILL_MS);
    let (old, new) = (sum(old), sum(new));
    goes_on
        && broken.len() >= LEAST_SLOTS
        && new.requests >= LEAST_REQUESTS
        && new.errors >= LEAST_ERRORS
        && new.errors * 100 >= new.requests * LEAST_PERCENT
        && new.rate() > old.rate() * TIMES_AS_MANY
        && new.range().0 > old.range().1
}

async fn count(engine: &Engine, row: &deploys::Model, since: i64, until: i64) -> Result<Slots> {
    let rows: Vec<(i64, i64, i64)> = requests::Entity::find()
        .select_only()
        .column_as(Expr::cust(format!("at / {SLOT_MS}")), "slot")
        .column_as(Expr::cust("COUNT(*)"), "requests")
        .column_as(Expr::cust("COUNT(CASE WHEN status >= 500 THEN 1 END)"), "errors")
        .filter(requests::Column::ServiceId.eq(&row.service_id))
        .filter(requests::Column::DeployId.eq(&row.id))
        .filter(requests::Column::At.gte(since))
        .filter(requests::Column::At.lt(until))
        .group_by(Expr::cust(format!("at / {SLOT_MS}")))
        .into_tuple()
        .all(engine.cx.db.usage())
        .await?;
    Ok(rows
        .into_iter()
        .map(|(slot, requests, errors)| (slot, Count { requests, errors }))
        .collect())
}

/// A line for the log of a version that just went live.
pub(super) async fn says(engine: &Engine, row: &deploys::Model) -> Result<Option<&'static str>> {
    let db = engine.cx.db.read();
    let service = Found::find_active(db, &row.service_id).await?.service;
    if !AppSettings::read(&service.settings.0)?.undo_on_errors {
        return Ok(None);
    }
    Ok(Some(if request_logs::is_on(db, &service.id).await? {
        "If clearly more visitors get server errors in the next 10 minutes, the version before goes \
         live again"
    } else {
        "Podnest cannot watch the errors of visitors, because the request log of this app is off"
    }))
}

/// Looks at every version that is new and live.
pub async fn watch(engine: &Engine) -> Result<()> {
    let now = engine.cx.clock.now_ms();
    let young = deploys::Entity::find()
        .filter(deploys::Column::LiveAt.gt(now - WATCH_MS))
        .filter(deploys::Column::State.eq(DeployState::Ready))
        // Once something was said about it, it is over.
        .filter(not_told())
        // One that went live later was chosen by somebody, or is the one that Podnest went back to.
        .filter(Expr::col(deploys::Column::LiveAt).equals(deploys::Column::ReadyAt));
    for row in young.all(engine.cx.db.read()).await? {
        if let Err(error) = look(engine, &row, now).await {
            tracing::error!("The errors of {} could not be looked at: {error}", row.id);
        }
    }
    Ok(())
}

/// The app, if `row` is the version that its visitors see and a person wants it watched.
async fn watched(engine: &Engine, row: &deploys::Model) -> Result<Option<Found>> {
    let db = engine.cx.db.read();
    let found = match Found::find_active(db, &row.service_id).await {
        Err(Error::NotFound { .. }) => return Ok(None),
        found => found?,
    };
    let service = &found.service;
    let watched = service.kind == ServiceKind::App
        && service.live_deploy_id.as_ref() == Some(&row.id)
        && AppSettings::read(&service.settings.0)?.undo_on_errors
        && request_logs::is_on(db, &service.id).await?
        && !is_stopped(db, &service.id).await?
        && !is_moving(db, &service.id).await?
        && !is_going_back(db, &service.id).await?;
    Ok(watched.then_some(found))
}

async fn look(engine: &Engine, row: &deploys::Model, now: i64) -> Result<()> {
    let (Some(live_at), Some(found)) = (row.live_at, watched(engine, row).await?) else {
        return Ok(());
    };
    let db = engine.cx.db.read();
    // The one that visitors saw before, whatever its number.
    let old = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&row.service_id))
        .filter(deploys::Column::Id.ne(&row.id))
        .filter(deploys::Column::State.eq(DeployState::Ready))
        .filter(deploys::Column::LiveAt.lte(live_at))
        .order_by_desc(deploys::Column::LiveAt)
        .order_by_desc(deploys::Column::Number)
        .one(db)
        .await?;
    let Some(old) = old else { return Ok(()) };
    let new_count = count(engine, row, live_at, i64::MAX).await?;
    let old_count = count(engine, &old, live_at - BEFORE_MS, live_at).await?;
    if !is_worse(&old_count, &new_count, now) {
        return Ok(());
    }
    let why = in_words(sum(&old_count), sum(&new_count));

    let tried = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(&row.service_id)))
        .filter(jobs::Column::Kind.eq(JobKind::Switch))
        .order_by_desc(jobs::Column::Id)
        .all(db)
        .await?;
    let tried = tried.iter().find(|job| job.payload.0["instead_of"] == *row.id);
    match tried.map(|job| job.state) {
        // It ends without a word if the moment was bad, such as during a move. This one is good.
        None | Some(JobState::Canceled | JobState::Done) => {}
        Some(JobState::Failed) => {
            return stays(engine, row, &found.place, &why, "going back failed").await;
        }
        // It is on its way.
        Some(JobState::Waiting | JobState::Running) => return Ok(()),
    }
    if !can_open(&old) {
        let reason = "the version before is not on the server any more";
        return stays(engine, row, &found.place, &why, reason).await;
    }
    if let Some(reason) = keeps_from_undo(engine, row, &old).await? {
        return stays(engine, row, &found.place, &why, reason).await;
    }
    let action =
        UndoDeploy { deploy_id: row.id.clone(), back_to: old.id.clone(), why: why.clone() };
    match run(&engine.cx, &Actor::system("undo"), action).await {
        Ok(_) => Ok(()),
        Err(error @ Error::Internal(_)) => Err(error),
        Err(error) => stays(engine, row, &found.place, &why, &sentence(&error)).await,
    }
}

/// A reason as the end of a sentence.
fn sentence(error: &Error) -> String {
    error.public_message().trim_end_matches('.').to_owned()
}

fn in_words(old: Count, new: Count) -> String {
    let of = |count: Count| format!("{} of {}", count.errors, count.requests);
    format!(
        "{} requests to this version ended in a server error. With the version before it was {}.",
        of(new),
        of(old)
    )
}

/// The job of `UndoDeploy`. The old version must run and answer first, otherwise the new one stays.
async fn go_back(engine: &Engine, job: &Job) -> Result<()> {
    let text = |name: &str| job.payload[name].as_str().context("unusable job").internal();
    let (old_id, bad_id, why) = (text("deploy_id")?, text("instead_of")?, text("why")?);
    let bad = find(engine, bad_id).await?;
    let old = find(engine, old_id).await?;
    let Some(found) = watched(engine, &bad).await? else {
        // Interrupted right after the switch, so only the news is missing.
        let service = Found::find_active(engine.cx.db.read(), &bad.service_id).await?;
        if job.tries > 1 && service.service.live_deploy_id.as_deref() == Some(old_id) {
            return went_back(engine, &bad, &old, &service.place, why).await;
        }
        return Ok(());
    };
    // The app may have changed its database since the job was made.
    if let Some(reason) = keeps_from_undo(engine, &bad, &old).await? {
        return stays(engine, &bad, &found.place, why, reason).await;
    }
    let woken = async {
        let (old, held) = rollback::wake_holding(engine, old_id, "go live again").await?;
        spread::wake(engine, &found, &old).await?;
        Ok::<_, Error>(held)
    };
    let held = match woken.await {
        Ok(held) => held,
        Err(error) => {
            tracing::warn!("{old_id} cannot take the place of {bad_id}: {error}");
            // Its own log says why. The reason can hold what the app printed.
            to_sleep(engine, &found, old_id).await?;
            let reason = "the version before could not start again";
            return stays(engine, &bad, &found.place, why, reason).await;
        }
    };
    // Meanwhile a person can have changed their mind, and the app its database.
    let keeps = match watched(engine, &bad).await? {
        None => {
            to_sleep(engine, &found, old_id).await?;
            return Ok(());
        }
        Some(_) => keeps_from_undo(engine, &bad, &old).await?,
    };
    if let Some(reason) = keeps {
        to_sleep(engine, &found, old_id).await?;
        return stays(engine, &bad, &found.place, why, reason).await;
    }
    if switch::change(engine, &old, Who::InsteadOf(bad_id)).await? {
        // Going back with the database may have begun meanwhile. It gives the ports to its version.
        if !is_going_back(engine.cx.db.read(), &old.service_id).await? {
            switch::take_ports(engine, &old, &held).await;
        }
        drop(held);
        went_back(engine, &bad, &old, &found.place, why).await?;
    }
    Ok(())
}

/// The version that was started and is not needed. It asks again whether it is live by then.
async fn to_sleep(engine: &Engine, found: &Found, id: &str) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    sleep_later(engine, &tx, &found.service, id, 0).await?;
    tx.commit().await
}

async fn went_back(
    engine: &Engine,
    bad: &deploys::Model,
    old: &deploys::Model,
    place: &Place,
    why: &str,
) -> Result<()> {
    let text = format!(
        "{why} So Podnest went back to deploy #{}. The next deploy goes live as usual.",
        old.number
    );
    tell(engine, bad, place, ("deploy.undone", Level::Warning, "went back by itself"), text).await
}

async fn stays(
    engine: &Engine,
    bad: &deploys::Model,
    place: &Place,
    why: &str,
    reason: &str,
) -> Result<()> {
    let text = format!("{why} Podnest did not go back by itself, because {reason}.");
    tell(engine, bad, place, ("deploy.errors", Level::Error, "gives more errors"), text).await
}

/// Nothing was said about its errors yet. That its command failed is another matter.
fn not_told() -> Condition {
    Condition::any()
        .add(deploys::Column::Reason.is_null())
        .add(deploys::Column::Reason.starts_with(AFTER_FAILED))
}

/// Once for each deploy: as its reason, in its log, and to the team.
async fn tell(
    engine: &Engine,
    bad: &deploys::Model,
    place: &Place,
    (event, level, title): (&str, Level, &str),
    text: String,
) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let first = deploys::Entity::update_many()
        .set(deploys::ActiveModel { reason: Set(Some(text.clone())), ..Default::default() })
        .filter(deploys::Column::Id.eq(&bad.id))
        .filter(not_told())
        .exec(&*tx)
        .await?;
    if first.rows_affected == 0 {
        return Ok(());
    }
    let name = Found::find(&*tx, &bad.service_id).await?.service.name;
    alert::say(engine, &tx, bad, place, (event, level, format!("{name} {title}"), text.clone()))
        .await?;
    tx.commit().await?;
    let log = log::Writer::start(engine, &bad.id, &BTreeMap::new()).await?;
    log.say(&text).await;
    log.finish().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000 * SLOT_MS;

    /// So many slots with the same numbers in each, up to now.
    fn slots(count: i64, requests: i64, errors: i64) -> Slots {
        let last = NOW / SLOT_MS;
        (0..count).map(|slot| (last - slot, Count { requests, errors })).collect()
    }

    #[test]
    fn a_clear_jump_counts() {
        // Every request fails, on an app with few visitors.
        assert!(is_worse(&slots(5, 1, 0), &slots(5, 4, 4), NOW));
        // One in ten fails, on a busy one.
        assert!(is_worse(&slots(40, 50, 0), &slots(4, 50, 5), NOW));
        // It was not perfect before either.
        assert!(is_worse(&slots(40, 100, 2), &slots(4, 100, 20), NOW));
    }

    #[test]
    fn a_few_visitors_say_nothing() {
        assert!(!is_worse(&slots(40, 5, 0), &slots(4, 1, 1), NOW));
        // 19 requests, all broken.
        let mut new = slots(4, 4, 4);
        new.insert(NOW / SLOT_MS - 9, Count { requests: 3, errors: 3 });
        assert!(!is_worse(&slots(40, 5, 0), &new, NOW));
        // Nobody came to the version before, so there is nothing to compare with.
        assert!(!is_worse(&Slots::new(), &slots(10, 50, 50), NOW));
        // Two visits do not show that it was better.
        assert!(!is_worse(&slots(2, 1, 0), &slots(5, 10, 5), NOW));
    }

    #[test]
    fn errors_as_before_do_not_count() {
        assert!(!is_worse(&slots(40, 100, 20), &slots(20, 100, 22), NOW));
        // Clearly more, but not three times as many.
        assert!(!is_worse(&slots(40, 1000, 100), &slots(20, 1000, 200), NOW));
        // Clearly more, but only one in 100.
        assert!(!is_worse(&slots(40, 1000, 0), &slots(20, 1000, 10), NOW));
        assert!(!is_worse(&slots(40, 100, 0), &slots(20, 100, 0), NOW));
    }

    #[test]
    fn one_bad_moment_does_not_count() {
        let mut new = slots(20, 20, 0);
        for back in [10, 11, 12] {
            new.insert(NOW / SLOT_MS - back, Count { requests: 200, errors: 200 });
        }
        assert!(!is_worse(&slots(40, 20, 0), &new, NOW));
        // Long enough, but over by now.
        new.insert(NOW / SLOT_MS - 13, Count { requests: 200, errors: 200 });
        assert!(!is_worse(&slots(40, 20, 0), &new, NOW));
        new.insert(NOW / SLOT_MS - 1, Count { requests: 20, errors: 20 });
        assert!(is_worse(&slots(40, 20, 0), &new, NOW));
    }
}
