use std::collections::{HashMap, HashSet};

use podnest_actions::areas::backups::{self as area, Held, open_jobs};
use podnest_core::{Result, created_at_ms};
use podnest_db::{
    entities::{backup_plans, backups},
    kinds::{BackupReason, BackupState},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, QueryOrder},
};

use super::Backups;

/// How long a person can see that a backup failed.
const KEEP_FAILED_MS: i64 = 30 * 24 * 60 * 60 * 1000;

impl Backups<'_> {
    /// Ends backups that nobody works on any more, and has those deleted that are no longer wanted.
    pub async fn tidy(&self) -> Result<()> {
        let cx = &self.engine.cx;
        // All in one transaction, so that nobody can start to restore one of them meanwhile.
        let tx = cx.db.begin_write().await?;
        self.explain_given_up(&tx).await?;
        let jobs = open_jobs(&*tx).await?;
        let rows = backups::Entity::find().order_by_desc(backups::Column::Id).all(&*tx).await?;
        let plans: HashMap<_, _> = backup_plans::Entity::find()
            .all(&*tx)
            .await?
            .into_iter()
            .map(|plan| (plan.id.clone(), plan))
            .collect();
        let held = still_held(&rows, &area::all_held_data(&*tx).await?);
        let needed = |id: &String| area::is_named(&jobs, id) || held.contains(id);
        let rows: Vec<_> = rows.into_iter().map(|row| (needed(&row.id), row)).collect();

        for row in too_old(&rows, &plans, cx.clock.now_ms()) {
            area::remove_later(cx, &tx, &row.id).await?;
        }
        let mut half = Vec::new();
        for (_, row) in rows.into_iter().filter(|(named, row)| !named && is_open(row.state)) {
            tracing::warn!("the backup {} was interrupted too often, or canceled", row.id);
            let mut row = row.into_active_model();
            row.state = Set(BackupState::Failed);
            half.push(row.update(&*tx).await?);
        }
        tx.commit().await?;
        // If a store does not answer now, the file goes together with the row later.
        for row in half {
            let failed = Some("It was interrupted too often, or canceled.");
            if let Err(error) = self.tell(&row, failed).await {
                tracing::warn!("nobody was told that the backup {} failed: {error}", row.id);
            }
            if let Err(error) = self.remove_file(&row).await {
                tracing::warn!("what is left of the backup {} stays for now: {error}", row.id);
            }
        }
        Ok(())
    }

    async fn remove_file(&self, row: &backups::Model) -> Result<()> {
        let Some(name) = &row.location else { return Ok(()) };
        self.store(&row.store_id).await?.remove(name).await
    }

    /// Deletes a backup and its file.
    pub(super) async fn remove(&self, id: &str) -> Result<()> {
        let cx = &self.engine.cx;
        let Some(row) = backups::Entity::find_by_id(id).one(cx.db.read()).await? else {
            return Ok(());
        };
        self.remove_file(&row).await?;
        let tx = cx.db.begin_write().await?;
        backups::Entity::delete_by_id(id).exec(&*tx).await?;
        tx.commit().await
    }
}

fn is_open(state: BackupState) -> bool {
    matches!(state, BackupState::Queued | BackupState::Running)
}

/// What it is a backup of. `None` if that was removed for good.
fn thing(row: &backups::Model) -> Option<(&str, Option<&str>)> {
    let id = row.service_id.as_deref().or_else(|| area::is_own(row).then_some(area::PODNEST));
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

/// Which backups can go. `rows` has the newest first, each with whether it is needed.
///
/// The newest good backup of a service always stays, even if it is too old: when backups have
/// stopped working, it is the only one left. Two kinds never take the place of a good one: one that
/// failed its check, and the copy from right before a restore, which may hold the very data that
/// somebody wanted to get rid of. A file from elsewhere counts like that copy. Those go when their time is over. But a check can be wrong, so the
/// newest one that failed it stays until there is a newer good one.
fn too_old<'a>(
    rows: &'a [(bool, backups::Model)],
    plans: &HashMap<String, backup_plans::Model>,
    now: i64,
) -> Vec<&'a backups::Model> {
    let mut has_newer = HashSet::new();
    let mut has_newer_broken = HashSet::new();
    let mut of_plan: HashMap<&str, i64> = HashMap::new();
    let mut old = Vec::new();
    for (named, row) in rows {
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
                    && thing(row)
                        .is_some_and(|of| !has_newer.contains(&of) && has_newer_broken.insert(of));
                if !named && !newest && row.expires_at.is_some_and(|end| end <= now) {
                    old.push(row);
                }
            }
            BackupState::Done => {
                let only_one = thing(row).is_some_and(|of| has_newer.insert(of));
                let plan = row.plan_id.as_ref().and_then(|id| plans.get(id));
                let over = plan.is_some_and(|plan| {
                    let count = of_plan.entry(&row.plan_id.as_ref().unwrap()[..]).or_default();
                    *count += 1;
                    plan.keep_count.is_some_and(|most| *count > most)
                });
                let expired = row.expires_at.is_some_and(|end| end <= now);
                if (over || expired) && !only_one && !named {
                    old.push(row);
                }
            }
        }
    }
    old
}

#[cfg(test)]
mod tests {
    use podnest_core::new_id;

    use super::*;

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
            checksum: None,
            location: None,
            reason: BackupReason::Schedule,
            verified_at: None,
            verify_result: None,
            expires_at,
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
        let old = too_old(&rows, &plans(keep_count), NOW);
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
        let own = || copy(area::OWN_FOLDER);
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

    #[test]
    fn a_failure_can_be_seen_for_a_while() {
        let mut old = backup(BackupState::Failed, None, None);
        assert_eq!(too_old(&[(false, old.clone())], &plans(None), 0).len(), 0);
        old.expires_at = None;
        assert_eq!(too_old(&[(false, old)], &plans(None), NOW).len(), 1);
    }
}
