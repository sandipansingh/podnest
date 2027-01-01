//! Which backups stay. `engine` deletes the others, and a person sees them before a plan changes.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, NaiveDate, Weekday};
use chrono_tz::Tz;
use podnest_core::{Result, created_at_ms};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backups, settings},
    kinds::{BackupReason, BackupState},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Held, PODNEST, REMOVE, all_held_data, expiry, is_named, is_own, open_jobs, recovery::save,
};

/// How long a person can see that a backup failed.
const KEEP_FAILED_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// How many days, weeks and months keep their newest backup. 0 is none of them. Only those with a
/// backup count, so a pause never costs an older one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByTime {
    pub daily: i64,
    pub weekly: i64,
    pub monthly: i64,
}

/// By plan. `None` if what is saved cannot be read, and then all of its backups stay.
pub type AllByTime = HashMap<String, Option<ByTime>>;

fn key(plan_id: &str) -> String {
    format!("backups.keep:{plan_id}")
}

impl ByTime {
    pub(super) fn any(self) -> Option<Self> {
        (self != Self::default()).then_some(self)
    }

    /// Of one plan.
    pub async fn of(db: &impl ConnectionTrait, plan_id: &str) -> Result<Option<Self>> {
        let key = settings::Column::Key.eq(key(plan_id));
        let saved = settings::Entity::find().filter(key).one(db).await?;
        Ok(saved.and_then(|row| read(&row)))
    }

    pub async fn all(db: &impl ConnectionTrait) -> Result<AllByTime> {
        let start = key("");
        let saved = settings::Entity::find().filter(settings::Column::Key.starts_with(&start));
        let rows = saved.all(db).await?.into_iter();
        Ok(rows
            .filter_map(|row| Some((row.key.strip_prefix(&start)?.into(), read(&row))))
            .collect())
    }

    pub(super) async fn save(tx: &WriteTx, plan_id: &str, by_time: Option<Self>) -> Result<()> {
        match by_time {
            Some(by_time) => save(tx, &key(plan_id), json!(by_time)).await,
            None => Self::forget(tx, [plan_id]).await,
        }
    }

    pub(super) async fn forget<'a>(
        tx: &WriteTx,
        plan_ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        settings::Entity::delete_many()
            .filter(settings::Column::Key.is_in(plan_ids.into_iter().map(key)))
            .exec(&**tx)
            .await?;
        Ok(())
    }
}

fn read(row: &settings::Model) -> Option<ByTime> {
    let saved = row.value.as_ref().and_then(|value| ByTime::deserialize(&value.0).ok());
    // Zeros are never saved. Read as they are, they would keep only the newest backup.
    let makes_sense = |by: &ByTime| by.daily.min(by.weekly).min(by.monthly) >= 0;
    let saved = saved.filter(makes_sense).and_then(ByTime::any);
    if saved.is_none() {
        tracing::warn!("{} cannot be read, so all backups of this plan stay", row.key);
    }
    saved
}

/// All backups, and what decides about them.
pub struct Kept {
    /// The newest first, each with whether something needs it. Without those that are being deleted:
    /// they must not take the place of one that stays.
    rows: Vec<(bool, backups::Model)>,
    plans: HashMap<String, backup_plans::Model>,
    by_time: AllByTime,
}

impl Kept {
    pub async fn load(db: &impl ConnectionTrait) -> Result<Self> {
        let jobs = open_jobs(db).await?;
        let (leaving, jobs): (Vec<_>, Vec<_>) =
            jobs.into_iter().partition(|job| job["handler"] == REMOVE);
        let rows = backups::Entity::find().order_by_desc(backups::Column::Id).all(db).await?;
        let rows: Vec<_> = rows.into_iter().filter(|row| !is_named(&leaving, &row.id)).collect();
        let held = still_held(&rows, &all_held_data(db).await?);
        let needed = |id: &String| is_named(&jobs, id) || held.contains(id);
        let plans = backup_plans::Entity::find().all(db).await?;
        Ok(Self {
            rows: rows.into_iter().map(|row| (needed(&row.id), row)).collect(),
            plans: plans.into_iter().map(|plan| (plan.id.clone(), plan)).collect(),
            by_time: ByTime::all(db).await?,
        })
    }

    /// Those that nobody works on any more, although they are not finished.
    pub fn half(self) -> impl Iterator<Item = backups::Model> {
        let open = |(named, row): &(bool, backups::Model)| !named && is_open(row.state);
        self.rows.into_iter().filter(open).map(|(_, row)| row)
    }

    /// What goes only because this plan changes, the newest first.
    pub(super) fn lost(
        mut self,
        new: &backup_plans::Model,
        by_time: Option<ByTime>,
        now: i64,
    ) -> Vec<backups::Model> {
        let goes_anyway: HashSet<_> = self.old(now).into_iter().map(|row| row.id.clone()).collect();
        let old = self.plans.insert(new.id.clone(), new.clone());
        match by_time {
            Some(by_time) => self.by_time.insert(new.id.clone(), Some(by_time)),
            None => self.by_time.remove(&new.id),
        };
        if old.is_some_and(|old| old.keep_days != new.keep_days) {
            for (_, row) in &mut self.rows {
                if row.plan_id.as_ref() == Some(&new.id) {
                    row.expires_at = expiry(new, created_at_ms(&row.id).unwrap_or_default());
                }
            }
        }
        let lost = self.old(now).into_iter().filter(|row| !goes_anyway.contains(&row.id));
        lost.cloned().collect()
    }

    /// What the plans that are switched on back up, each with its place.
    fn in_use(&self) -> HashSet<(Of<'_>, &str)> {
        let on = self.plans.values().filter(|plan| plan.enabled);
        on.map(|plan| {
            let id = plan.service_id.as_deref().unwrap_or(PODNEST);
            ((id, plan.part.as_deref()), &*plan.store_id)
        })
        .collect()
    }

    /// Which backups can go, the newest first.
    ///
    /// The newest good backup of a service always stays, even if it is too old: when backups have
    /// stopped working, it is the only one left. So does the newest one that passed its check, because
    /// nobody knows yet whether those after it work. Two kinds never take the place of a good one: one that
    /// failed its check, and the copy from right before a restore, which may hold the very data that
    /// somebody wanted to get rid of. A file from elsewhere counts like that copy. Those go when their
    /// time is over. But a check can be wrong, so the newest one that failed it stays until there is a
    /// newer good one.
    ///
    /// Each place that a plan uses keeps its own newest: one on the server itself is no help when the
    /// server is lost.
    pub fn old(&self, now: i64) -> Vec<&backups::Model> {
        let in_use = self.in_use();
        let mut has_newer = HashSet::new();
        let mut has_newer_checked = HashSet::new();
        let mut in_place = HashSet::new();
        let mut in_place_checked = HashSet::new();
        let mut has_newer_broken = HashSet::new();
        let mut of_plan: HashMap<&str, Rule> = HashMap::new();
        let mut old = Vec::new();
        for (named, row) in &self.rows {
            match row.state {
                BackupState::Queued | BackupState::Running => {}
                BackupState::Failed => {
                    let made_at = created_at_ms(&row.id).unwrap_or_default();
                    if !named && made_at + KEEP_FAILED_MS <= now {
                        old.push(row);
                    }
                }
                BackupState::Done if row.verify_result.is_some() || is_aside(row) => {
                    let newest = !is_aside(row)
                        && thing(row).is_some_and(|of| {
                            !has_newer.contains(&of) && has_newer_broken.insert(of)
                        });
                    if !named && !newest && row.expires_at.is_some_and(|end| end <= now) {
                        old.push(row);
                    }
                }
                BackupState::Done => {
                    let of = thing(row);
                    let place = of.map(|of| (of, &*row.store_id)).filter(|at| in_use.contains(at));
                    let checked = row.verified_at.is_some();
                    // Each is asked, because one backup can be the newest in both ways.
                    let needed = [
                        of.is_some_and(|of| has_newer.insert(of)),
                        checked && of.is_some_and(|of| has_newer_checked.insert(of)),
                        place.is_some_and(|at| in_place.insert(at)),
                        checked && place.is_some_and(|at| in_place_checked.insert(at)),
                    ];
                    let plan = row.plan_id.as_ref().and_then(|id| self.plans.get(id));
                    let over = plan.is_some_and(|plan| {
                        let rule = of_plan.entry(&plan.id).or_insert_with(|| self.rule(plan));
                        !rule.keeps(row)
                    });
                    let expired = row.expires_at.is_some_and(|end| end <= now);
                    if (over || expired) && !needed.contains(&true) && !named {
                        old.push(row);
                    }
                }
            }
        }
        old
    }

    fn rule(&self, plan: &backup_plans::Model) -> Rule {
        match (self.by_time.get(&plan.id), plan.time_zone.parse()) {
            (None, _) => plan.keep_count.map_or(Rule::All, Rule::Newest),
            (Some(Some(by_time)), Ok(zone)) => Rule::ByTime(Buckets::new(*by_time, zone)),
            // What is not understood must not cost a backup.
            _ => Rule::All,
        }
    }
}

fn is_open(state: BackupState) -> bool {
    matches!(state, BackupState::Queued | BackupState::Running)
}

/// A service and one database in it, if it is only for that.
type Of<'a> = (&'a str, Option<&'a str>);

/// What it is a backup of. `None` if that was removed for good.
fn thing(row: &backups::Model) -> Option<Of<'_>> {
    let id = row.service_id.as_deref().or_else(|| is_own(row).then_some(PODNEST));
    // The volumes of a project and each database in it are different things.
    Some((id?, row.part.as_deref()))
}

/// Whether it never takes the place of a real backup.
fn is_aside(row: &backups::Model) -> bool {
    matches!(row.reason, BackupReason::BeforeRestore | BackupReason::Upload)
}

/// The backups that services were restored from last, as long as there is no newer good one. A lost
/// server gets these.
fn still_held(rows: &[backups::Model], held: &[(String, Held)]) -> HashSet<String> {
    let newer = |row: &backups::Model, service: &str, at: i64| {
        row.service_id.as_deref() == Some(service)
            // One database of a project is not all its data.
            && row.part.is_none()
            && row.state == BackupState::Done
            && row.verify_result.is_none()
            && row.reason != BackupReason::Upload
            && created_at_ms(&row.id).is_some_and(|made| made > at)
    };
    held.iter()
        .filter(|(service, held)| !rows.iter().any(|row| newer(row, service, held.at)))
        .map(|(_, held)| held.backup_id.clone())
        .collect()
}

/// What a plan keeps. It is asked about each good backup, the newest first.
enum Rule {
    All,
    /// So many more.
    Newest(i64),
    ByTime(Buckets),
}

impl Rule {
    fn keeps(&mut self, row: &backups::Model) -> bool {
        match self {
            Self::All => true,
            Self::Newest(left) => {
                *left -= 1;
                *left >= 0
            }
            Self::ByTime(buckets) => buckets.keeps(row),
        }
    }
}

/// The days, weeks and months that have a backup already.
struct Buckets {
    by_time: ByTime,
    zone: Tz,
    days: HashSet<NaiveDate>,
    /// By their Monday.
    weeks: HashSet<NaiveDate>,
    /// By their first day.
    months: HashSet<NaiveDate>,
}

impl Buckets {
    fn new(by_time: ByTime, zone: Tz) -> Self {
        let (days, weeks, months) = Default::default();
        Self { by_time, zone, days, weeks, months }
    }

    fn keeps(&mut self, row: &backups::Model) -> bool {
        let made = created_at_ms(&row.id).and_then(DateTime::from_timestamp_millis);
        let Some(made) = made else { return true };
        let day = made.with_timezone(&self.zone).date_naive();
        let week = day.week(Weekday::Mon).first_day();
        let month = day.with_day(1).unwrap_or(day);
        let ByTime { daily, weekly, monthly } = self.by_time;
        let is_new =
            |seen: &mut HashSet<_>, one, most: i64| (seen.len() as i64) < most && seen.insert(one);
        // All three are asked, because one backup can count for each of them.
        let kept = [
            is_new(&mut self.days, day, daily),
            is_new(&mut self.weeks, week, weekly),
            is_new(&mut self.months, month, monthly),
        ];
        kept.contains(&true)
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::new_id;

    use super::{super::OWN_FOLDER, *};

    const NOW: i64 = 4_000_000_000_000;

    fn backup(state: BackupState, plan: Option<&str>, expires_at: Option<i64>) -> backups::Model {
        backups::Model {
            id: new_id("bak"),
            plan_id: plan.map(str::to_owned),
            service_id: Some("svc_1".into()),
            part: None,
            store_id: "bst_1".into(),
            state,
            size_bytes: None,
            plain_bytes: None,
            checksum: None,
            location: None,
            reason: BackupReason::Schedule,
            verified_at: None,
            verify_result: None,
            expires_at,
            left_out: None,
        }
    }

    fn plans(keep_count: Option<i64>) -> HashMap<String, backup_plans::Model> {
        let plan = backup_plans::Model {
            id: "bpl_1".into(),
            service_id: Some("svc_1".into()),
            part: None,
            store_id: "bst_1".into(),
            schedule: "0 3 * * *".into(),
            time_zone: "UTC".into(),
            keep_count,
            keep_days: None,
            enabled: true,
        };
        HashMap::from([(plan.id.clone(), plan)])
    }

    /// The positions of those that go.
    fn gone(rows: Vec<backups::Model>, keep_count: Option<i64>, named: &[usize]) -> Vec<usize> {
        let rows: Vec<_> =
            rows.into_iter().enumerate().map(|(i, row)| (named.contains(&i), row)).collect();
        let kept = Kept { rows, plans: plans(keep_count), by_time: HashMap::new() };
        let (old, rows) = (kept.old(NOW), &kept.rows);
        old.iter().map(|old| rows.iter().position(|(_, row)| row.id == old.id).unwrap()).collect()
    }

    #[test]
    fn only_the_wanted_number_of_a_plan_stays() {
        use BackupState::*;
        let plan = Some("bpl_1");
        let rows = || {
            vec![
                backup(Queued, plan, None),
                backup(Done, plan, None),
                backup(Done, None, None),
                backup(Done, plan, None),
                backup(Done, plan, None),
                backup(Done, plan, None),
            ]
        };
        assert_eq!(gone(rows(), Some(2), &[]), [4, 5]);
        assert_eq!(gone(rows(), Some(2), &[4]), [5], "a job still needs it");
        assert_eq!(gone(rows(), None, &[]), [0; 0]);
    }

    #[test]
    fn what_a_service_was_restored_from_stays_until_there_is_something_newer() {
        let first = backup(BackupState::Done, None, None);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let before = backup(BackupState::Done, None, None);
        let at = created_at_ms(&before.id).unwrap() + 1;
        let held = [("svc_1".to_owned(), Held { backup_id: first.id.clone(), at })];
        let id = first.id.clone();
        let mut rows = vec![before, first];
        assert!(still_held(&rows, &held).contains(&id));
        std::thread::sleep(std::time::Duration::from_millis(5));
        let failed = backup(BackupState::Failed, None, None);
        rows.insert(0, failed);
        assert!(still_held(&rows, &held).contains(&id));
        let part =
            backups::Model { part: Some("db".into()), ..backup(BackupState::Done, None, None) };
        rows.insert(0, part);
        assert!(still_held(&rows, &held).contains(&id));
        rows.insert(0, backup(BackupState::Done, None, None));
        assert!(still_held(&rows, &held).is_empty());
    }

    #[test]
    fn the_newest_good_one_stays_even_if_it_is_too_old() {
        use BackupState::*;
        let past = Some(NOW - 1);
        let rows = vec![
            backup(Running, None, past),
            backup(Done, None, past),
            backup(Done, None, past),
            backup(Done, None, Some(NOW + 1)),
        ];
        assert_eq!(gone(rows, None, &[]), [2]);
    }

    #[test]
    fn one_that_failed_its_check_protects_nothing_and_replaces_nothing() {
        let plan = Some("bpl_1");
        let broken = |expires_at| backups::Model {
            verify_result: Some("It cannot be read.".into()),
            ..backup(BackupState::Done, plan, expires_at)
        };
        let good = || backup(BackupState::Done, plan, Some(NOW - 1));
        assert_eq!(gone(vec![broken(None), good(), good()], Some(1), &[]), [2]);
        assert_eq!(gone(vec![good(), broken(Some(NOW - 1))], Some(1), &[]), [1]);
    }

    #[test]
    fn the_copy_from_before_a_restore_and_a_file_never_cost_a_good_one() {
        for reason in [BackupReason::BeforeRestore, BackupReason::Upload] {
            let copy = |expires_at| backups::Model {
                reason,
                ..backup(BackupState::Done, None, expires_at)
            };
            let good = || backup(BackupState::Done, Some("bpl_1"), Some(NOW - 1));
            assert_eq!(gone(vec![copy(Some(NOW + 1)), good()], Some(1), &[]), [0; 0]);
            assert_eq!(gone(vec![copy(Some(NOW - 1)), good()], Some(1), &[]), [0]);
        }
    }

    #[test]
    fn the_newest_backup_stays_even_if_its_check_failed() {
        let broken = || backups::Model {
            verify_result: Some("It is damaged.".into()),
            ..backup(BackupState::Done, Some("bpl_1"), Some(NOW - 1))
        };
        let good = || backup(BackupState::Done, Some("bpl_1"), Some(NOW - 1));
        assert_eq!(gone(vec![broken(), broken(), good(), good()], None, &[]), [1, 3]);
    }

    #[test]
    fn the_newest_copy_of_podnest_stays_but_not_that_of_a_removed_service() {
        let copy = |folder| backups::Model {
            service_id: None,
            location: Some(format!("{folder}/2027.backup")),
            ..backup(BackupState::Done, None, Some(NOW - 1))
        };
        let own = || copy(OWN_FOLDER);
        assert_eq!(gone(vec![own(), own(), copy("shop-db")], None, &[]), [1, 2]);
    }

    #[test]
    fn each_database_in_a_project_keeps_its_newest() {
        let of = |part: Option<&str>| backups::Model {
            part: part.map(str::to_owned),
            ..backup(BackupState::Done, None, Some(NOW - 1))
        };
        let rows = vec![of(Some("db")), of(None), of(Some("db")), of(Some("other")), of(None)];
        assert_eq!(gone(rows, None, &[]), [2, 4]);
    }

    /// One on the server itself is no help when the server is lost.
    #[test]
    fn each_place_of_a_plan_keeps_its_newest() {
        let end = Some(NOW - 1);
        let made = |store: &str, verified_at| backups::Model {
            store_id: store.into(),
            verified_at,
            ..backup(BackupState::Done, None, end)
        };
        let stay = |away: fn(&mut backup_plans::Model)| {
            let mut plans = plans(None);
            let mut plan = plans["bpl_1"].clone();
            (plan.id, plan.store_id) = ("bpl_2".into(), "bst_2".into());
            away(&mut plan);
            plans.insert(plan.id.clone(), plan);
            let rows = vec![
                made("bst_1", Some(1)),
                made("bst_1", Some(1)),
                made("bst_2", None),
                made("bst_2", Some(1)),
                made("bst_2", Some(1)),
                made("bst_3", Some(1)),
            ];
            let rows: Vec<_> = rows.into_iter().map(|row| (false, row)).collect();
            let kept = Kept { rows, plans, by_time: HashMap::new() };
            let old: Vec<_> = kept.old(NOW).iter().map(|row| row.id.clone()).collect();
            let rows = kept.rows.iter().enumerate();
            rows.filter(|(_, (_, row))| !old.contains(&row.id)).map(|(i, _)| i).collect::<Vec<_>>()
        };
        assert_eq!(stay(|_| {}), [0, 2, 3], "nobody uses the third place any more");
        assert_eq!(stay(|plan| plan.enabled = false), [0]);
        assert_eq!(stay(|plan| plan.part = Some("db".into())), [0], "that is something else");
        assert_eq!(stay(|plan| plan.service_id = None), [0]);
    }

    #[test]
    fn a_failure_can_be_seen_for_a_while() {
        let old = backup(BackupState::Failed, None, None);
        let kept = Kept { rows: vec![(false, old)], plans: plans(None), by_time: HashMap::new() };
        assert_eq!(kept.old(0).len(), 0);
        assert_eq!(kept.old(NOW).len(), 1);
    }

    /// The plan `bpl_1` with good and checked backups at these times, and any order.
    fn by_time(by_time: ByTime, zone: &str, mut times: Vec<String>) -> Kept {
        times.sort_by_key(|text| std::cmp::Reverse(at(text)));
        let row = |text: &String| backups::Model {
            id: format!("bak_{}", id_at(at(text))),
            verified_at: Some(1),
            ..backup(BackupState::Done, Some("bpl_1"), None)
        };
        let mut plans = plans(None);
        plans.get_mut("bpl_1").unwrap().time_zone = zone.into();
        Kept {
            rows: times.iter().map(|text| (false, row(text))).collect(),
            plans,
            by_time: HashMap::from([("bpl_1".into(), Some(by_time))]),
        }
    }

    fn at(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text).unwrap().timestamp_millis()
    }

    fn id_at(ms: i64) -> String {
        ulid::Ulid::from_parts(ms as u64, 1).to_string().to_lowercase()
    }

    /// Deletes what is old, and gives the times of the rest in UTC, such as `2027-01-04 03:00`.
    fn stays(kept: &mut Kept) -> Vec<String> {
        let old: HashSet<_> = kept.old(NOW).into_iter().map(|row| row.id.clone()).collect();
        kept.rows.retain(|(_, row)| !old.contains(&row.id));
        kept.rows.iter().map(|(_, row)| shown(row)).collect()
    }

    fn shown(row: &backups::Model) -> String {
        let made = DateTime::from_timestamp_millis(created_at_ms(&row.id).unwrap()).unwrap();
        made.format("%Y-%m-%d %H:%M").to_string()
    }

    const ALL: ByTime = ByTime { daily: 7, weekly: 4, monthly: 6 };

    #[test]
    fn a_year_leaves_days_weeks_and_months() {
        let first = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let day = |n| first + chrono::Days::new(n);
        let time = |n| format!("{}T03:00:00Z", day(n));
        // 31 December 2026 is a Thursday.
        let expected = [
            "2026-12-31",
            "2026-12-30",
            "2026-12-29",
            "2026-12-28",
            "2026-12-27",
            "2026-12-26",
            "2026-12-25", // the 7 days, with the Sundays below 4 weeks
            "2026-12-20",
            "2026-12-13", // and the months
            "2026-11-30",
            "2026-10-31",
            "2026-09-30",
            "2026-08-31",
            "2026-07-31",
        ]
        .map(|day| format!("{day} 03:00"));
        assert_eq!(stays(&mut by_time(ALL, "UTC", (0..365).map(time).collect())), expected);

        // The same if it is done after every backup, as in real life.
        let mut kept = by_time(ALL, "UTC", vec![time(0)]);
        for n in 1..365 {
            let mut new = by_time(ALL, "UTC", vec![time(n)]);
            new.rows.append(&mut kept.rows);
            kept = new;
            stays(&mut kept);
        }
        assert_eq!(stays(&mut kept), expected);
    }

    #[test]
    fn a_gap_costs_nothing_and_two_on_one_day_count_once() {
        let times = [
            "2027-06-10T03:00:00Z",
            "2027-06-10T02:00:00Z",
            "2027-03-02T03:00:00Z",
            "2027-03-01T03:00:00Z",
            "2026-01-05T03:00:00Z",
            "2025-01-05T03:00:00Z",
        ];
        let all = || times.map(str::to_owned).to_vec();
        let only = |daily, weekly, monthly| {
            stays(&mut by_time(ByTime { daily, weekly, monthly }, "UTC", all()))
        };
        assert_eq!(only(2, 0, 0), ["2027-06-10 03:00", "2027-03-02 03:00"]);
        assert_eq!(only(0, 3, 0), ["2027-06-10 03:00", "2027-03-02 03:00", "2026-01-05 03:00"]);
        assert_eq!(only(0, 0, 9).len(), 4);
        assert_eq!(only(3, 1, 1).len(), 3);
    }

    #[test]
    fn a_week_goes_over_new_year() {
        let times = ["2027-01-03T03:00:00Z", "2026-12-28T03:00:00Z", "2026-12-27T03:00:00Z"];
        let weekly = ByTime { weekly: 2, ..Default::default() };
        let left = stays(&mut by_time(weekly, "UTC", times.map(str::to_owned).to_vec()));
        assert_eq!(left, ["2027-01-03 03:00", "2026-12-27 03:00"]);
    }

    #[test]
    fn days_are_those_of_the_time_zone() {
        let daily = ByTime { daily: 9, ..Default::default() };
        let left = |zone, times: &[&str]| {
            stays(&mut by_time(daily, zone, times.iter().map(|&one| one.into()).collect()))
        };
        // 18:30 in UTC is midnight in India.
        let two = ["2027-01-04T18:00:00Z", "2027-01-04T19:00:00Z"];
        assert_eq!(left("UTC", &two), ["2027-01-04 19:00"]);
        assert_eq!(left("Asia/Kolkata", &two), ["2027-01-04 19:00", "2027-01-04 18:00"]);
        // In Berlin one of these days has 23 hours, the other 25, with 02:30 twice.
        let spring = ["2027-03-27T22:30:00Z", "2027-03-27T23:30:00Z", "2027-03-28T21:30:00Z"];
        assert_eq!(left("Europe/Berlin", &spring), ["2027-03-28 21:30", "2027-03-27 22:30"]);
        let autumn = ["2027-10-31T00:30:00Z", "2027-10-31T01:30:00Z", "2027-10-31T22:30:00Z"];
        assert_eq!(left("Europe/Berlin", &autumn), ["2027-10-31 22:30"]);
    }

    #[test]
    fn a_bad_one_never_takes_the_place_of_a_good_one() {
        let times = ["2027-01-05T05:00:00Z", "2027-01-05T04:00:00Z", "2027-01-05T03:00:00Z"];
        let daily = ByTime { daily: 1, ..Default::default() };
        let kept = || by_time(daily, "UTC", times.map(str::to_owned).to_vec());
        assert_eq!(stays(&mut kept()), ["2027-01-05 05:00"]);

        let mut broken = kept();
        broken.rows[0].1.verify_result = Some("It is damaged.".into());
        assert_eq!(stays(&mut broken), ["2027-01-05 05:00", "2027-01-05 04:00"]);
        for state in [BackupState::Failed, BackupState::Running] {
            let mut failed = kept();
            failed.rows[0].1.state = state;
            assert!(stays(&mut failed).contains(&"2027-01-05 04:00".to_owned()));
        }
        // Nobody knows yet whether the newer ones work, so the last one that does stays too.
        for unknown in [1, 2] {
            let mut rows = kept();
            for (_, row) in &mut rows.rows[..unknown] {
                row.verified_at = None;
            }
            let works = format!("2027-01-05 0{}:00", 5 - unknown);
            assert_eq!(stays(&mut rows), ["2027-01-05 05:00".to_owned(), works]);
        }

        let mut needed = kept();
        needed.rows[2].0 = true;
        assert_eq!(stays(&mut needed), ["2027-01-05 05:00", "2027-01-05 03:00"]);
    }

    #[test]
    fn nothing_goes_if_the_numbers_cannot_be_read() {
        let times = ["2027-01-05T05:00:00Z", "2027-01-05T04:00:00Z"].map(str::to_owned);
        let mut kept = by_time(ALL, "UTC", times.to_vec());
        kept.by_time.insert("bpl_1".into(), None);
        assert_eq!(stays(&mut kept).len(), 2);
        let saved = |value: serde_json::Value| {
            let (id, key) = ("set_1".into(), key("bpl_1"));
            read(&settings::Model {
                id,
                key,
                value: Some(podnest_db::values::Json(value)),
                value_sealed: None,
            })
        };
        assert_eq!(saved(json!(ALL)), Some(ALL));
        for wrong in [
            json!({}),
            json!({ "daily": 7 }),
            json!({ "daily": 0, "weekly": 0, "monthly": 0 }),
            json!({ "daily": 7, "weekly": -1, "monthly": 6 }),
        ] {
            assert_eq!(saved(wrong.clone()), None, "{wrong}");
        }
        let mut kept = by_time(ALL, "Mars/Base", times.to_vec());
        assert_eq!(stays(&mut kept).len(), 2);
    }

    #[test]
    fn the_last_one_that_passed_its_check_stays_until_another_does() {
        for (count, end) in [(Some(1), None), (None, Some(NOW - 1))] {
            let made = |verified_at| backups::Model {
                verified_at,
                ..backup(BackupState::Done, Some("bpl_1"), end)
            };
            let rows = vec![made(None), made(None), made(Some(1)), made(Some(1))];
            assert_eq!(gone(rows, count, &[]), [1, 3]);
            assert_eq!(gone(vec![made(Some(1)), made(Some(1))], count, &[]), [1]);
        }
    }

    #[test]
    fn a_stricter_plan_says_what_it_costs() {
        let times: Vec<_> = (1..=9).map(|day| format!("2027-02-0{day}T03:00:00Z")).collect();
        let lost = |kept: Kept, change: &dyn Fn(&mut backup_plans::Model), new, now| {
            let mut plan = kept.plans["bpl_1"].clone();
            change(&mut plan);
            kept.lost(&plan, new, now).iter().map(|row| shown(row)[8..10].into()).collect()
        };
        let days = |daily| ByTime { daily, ..Default::default() };
        let kept = |daily| by_time(days(daily), "UTC", times.clone());
        let none: [String; 0] = [];
        let now = at("2027-02-09T04:00:00Z");
        let found: Vec<String> = lost(kept(9), &|_| {}, Some(days(7)), now);
        assert_eq!(found, ["02", "01"]);
        let found: Vec<String> = lost(kept(7), &|_| {}, Some(days(9)), now);
        assert_eq!(found, none);
        // The two oldest go anyway.
        let found: Vec<String> = lost(kept(7), &|plan| plan.keep_count = Some(6), None, now);
        assert_eq!(found, ["03"]);
        let found: Vec<String> = lost(kept(9), &|plan| plan.keep_days = Some(3), None, now);
        assert_eq!(found, ["06", "05", "04", "03", "02", "01"]);
        // The zone of a plan moves the days too.
        let two = vec!["2027-01-04T18:00:00Z".into(), "2027-01-04T19:00:00Z".into()];
        let kept = by_time(days(9), "Asia/Kolkata", two);
        let found: Vec<String> =
            lost(kept, &|plan| plan.time_zone = "UTC".into(), Some(days(9)), now);
        assert_eq!(found, ["04"]);
    }
}
