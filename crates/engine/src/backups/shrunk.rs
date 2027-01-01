//! Tells the team when a planned backup is suddenly much smaller than the ones before. The backup
//! itself can be fine: a table was emptied, or an app lost its files. The older backups still have
//! them, but not for ever.
//!
//! It only reads the sizes that are saved, and keeps nothing in memory.

use podnest_actions::{Cx, areas::backups::Thing};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    entities::{alerts, backup_plans, backups},
    kinds::{AlertState, BackupState},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use podnest_integrations::notifications::{Level, Notice};

use crate::{monitoring::trouble::tell, work::Every};

/// Before the ID of the plan, with the database inside a project between them, as in `backup.failed`.
const RULE: &str = "backup.shrunk";
/// How many older backups say what is usual. After this many small ones, small is usual.
const BEFORE: usize = 5;
const FEWEST: usize = 2;
/// Something this small can halve because of a few lines.
const SMALLEST: i64 = 100 * 1024;

inventory::submit! {
    Every {
        name: "backups.shrunk",
        seconds: 10 * 60,
        run: |engine| Box::pin(async move { check(&engine.cx, engine.config.dashboard_domain.as_deref()).await }),
    }
}

/// The usual size, if the newest is less than half of it. `sizes` begins with the newest.
fn usual_if_shrunk(sizes: &[i64]) -> Option<i64> {
    let (newest, before) = sizes.split_first()?;
    let mut before = before.iter().take(BEFORE).copied().collect::<Vec<_>>();
    if before.len() < FEWEST {
        return None;
    }
    before.sort_unstable();
    let usual = before[(before.len() - 1) / 2];
    (usual >= SMALLEST && *newest < usual / 2).then_some(usual)
}

/// Looks at the newest backups of every plan once. The dashboard's domain is for the links.
pub async fn check(cx: &Cx, dashboard: Option<&str>) -> Result<()> {
    let db = cx.db.read();
    let plans = backup_plans::Entity::find().filter(backup_plans::Column::Enabled.eq(true));
    let plans = plans.all(db).await?;
    let known = alerts::Entity::find()
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::Rule.starts_with(format!("{RULE}:")))
        .all(db)
        .await?;
    let mut failed = None;
    for plan in &plans {
        let rule = rule(plan);
        let alert = known.iter().find(|alert| alert.rule == rule);
        // One plan that cannot be told about must not hide the others.
        if let Err(error) = at_plan(cx, dashboard, plan, alert).await {
            failed = Some(error);
        }
    }
    // The plan is gone or switched off.
    for alert in known {
        if !plans.iter().any(|plan| rule(plan) == alert.rule) {
            close(cx, dashboard, alert, None).await?;
        }
    }
    failed.map_or(Ok(()), Err)
}

fn rule(plan: &backup_plans::Model) -> String {
    format!("{RULE}:{}:{}", plan.part.as_deref().unwrap_or_default(), plan.id)
}

async fn at_plan(
    cx: &Cx,
    dashboard: Option<&str>,
    plan: &backup_plans::Model,
    alert: Option<&alerts::Model>,
) -> Result<()> {
    let db = cx.db.read();
    let newest = backups::Entity::find()
        .filter(backups::Column::PlanId.eq(&plan.id))
        // Another place may pack the same data in another way.
        .filter(backups::Column::StoreId.eq(&plan.store_id))
        .filter(backups::Column::State.eq(BackupState::Done))
        // One that cannot be restored has a message of its own, and its size says nothing.
        .filter(backups::Column::VerifyResult.is_null())
        .filter(backups::Column::SizeBytes.is_not_null())
        // Without one, it was found again after a server was lost (`recover`), and nobody knows how
        // large its files were before they were made smaller.
        .filter(backups::Column::Checksum.is_not_null())
        .order_by_desc(backups::Column::Id)
        .limit(BEFORE as u64 + 1)
        .all(db)
        .await?;
    // Files are made smaller, unless nobody could count them, and not in old backups. So this compares
    // how large they were before.
    let sizes: Vec<_> =
        newest.iter().filter_map(|backup| backup.plain_bytes.or(backup.size_bytes)).collect();
    let usual = usual_if_shrunk(&sizes);
    if usual.is_some() == alert.is_some() {
        return Ok(());
    }
    let thing = match Thing::find_saved(db, plan.service_id.as_deref(), plan.part.as_deref()).await
    {
        // It is in the bin.
        Err(Error::NotFound { .. }) => {
            return match alert {
                Some(alert) => close(cx, dashboard, alert.clone(), None).await,
                None => Ok(()),
            };
        }
        thing => thing?,
    };
    let name = thing.name();
    match (usual, alert) {
        (Some(usual), None) => {
            let title = format!("The backup of {name} is much smaller than usual");
            let text = format!(
                "The newest one holds {}, the ones before held about {}. If nobody deleted that much, \
                 data may be missing. Look at it now: the older backups still have it, until the \
                 plan deletes them.",
                size(sizes[0]),
                size(usual)
            );
            open(
                cx,
                dashboard,
                plan,
                thing.team_id(),
                notice(cx, RULE, Level::Warning, title, text),
            )
            .await
        }
        (None, Some(alert)) => {
            // Without that, small has become usual, and there is nothing to tell.
            let grew = sizes.len() > 1 && sizes[1] < sizes[0] / 2;
            let back = grew.then(|| {
                let title = format!("The backup of {name} has its usual size again");
                let text = format!("The newest one holds {}.", size(sizes[0]));
                notice(cx, "backup.grown", Level::Success, title, text)
            });
            close(cx, dashboard, alert.clone(), back).await
        }
        _ => Ok(()),
    }
}

async fn open(
    cx: &Cx,
    dashboard: Option<&str>,
    plan: &backup_plans::Model,
    team_id: &str,
    notice: Notice,
) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    alerts::Entity::insert(alerts::ActiveModel {
        id: Set(new_id("alr")),
        team_id: Set(team_id.to_owned()),
        // Empty for Podnest's own data.
        service_id: Set(plan.service_id.clone()),
        server_id: Set(None),
        rule: Set(rule(plan)),
        state: Set(AlertState::Open),
        opened_at: Set(cx.clock.now_ms()),
        closed_at: Set(None),
    })
    .exec_without_returning(&*tx)
    .await?;
    tell(&tx, &*cx.clock, dashboard, team_id, (plan.service_id.as_deref(), None), &notice).await?;
    tx.commit().await
}

/// Without a notice, the team is not told.
async fn close(
    cx: &Cx,
    dashboard: Option<&str>,
    alert: alerts::Model,
    notice: Option<Notice>,
) -> Result<()> {
    crate::monitoring::trouble::close(&cx.db, &*cx.clock, dashboard, &alert, notice.as_ref()).await
}

fn notice(cx: &Cx, event: &str, level: Level, title: String, text: String) -> Notice {
    Notice {
        event: event.to_owned(),
        level,
        title,
        text,
        facts: Vec::new(),
        url: None,
        at_ms: cx.clock.now_ms(),
    }
}

/// Such as `1.4 GB`.
fn size(bytes: i64) -> String {
    let (mut count, mut unit) = (bytes as f64 / 1024.0, "KB");
    for next in ["MB", "GB", "TB"] {
        if count < 1024.0 {
            break;
        }
        (count, unit) = (count / 1024.0, next);
    }
    if count < 10.0 { format!("{count:.1} {unit}") } else { format!("{count:.0} {unit}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: i64 = 1024 * 1024;

    #[test]
    fn only_a_large_drop_counts() {
        assert_eq!(usual_if_shrunk(&[4 * MB, 10 * MB, 10 * MB]), Some(10 * MB));
        assert_eq!(usual_if_shrunk(&[6 * MB, 10 * MB, 10 * MB]), None);
        assert_eq!(usual_if_shrunk(&[90 * MB, 10 * MB, 10 * MB]), None);
        // Too few to say what is usual, or too little data.
        assert_eq!(usual_if_shrunk(&[1, 10 * MB]), None);
        assert_eq!(usual_if_shrunk(&[1]), None);
        assert_eq!(usual_if_shrunk(&[]), None);
        assert_eq!(usual_if_shrunk(&[10, 20_000, 20_000]), None);
    }

    #[test]
    fn one_odd_backup_does_not_change_what_is_usual() {
        // It was large once, by accident.
        assert_eq!(usual_if_shrunk(&[10 * MB, 90 * MB, 10 * MB, 10 * MB]), None);
        assert_eq!(usual_if_shrunk(&[10 * MB, 90 * MB, 10 * MB]), None);
        // After three of five, small is usual.
        let sizes = [MB, MB, MB, 10 * MB, 10 * MB, 10 * MB];
        assert_eq!(usual_if_shrunk(&sizes), Some(10 * MB));
        assert_eq!(usual_if_shrunk(&[MB, MB, MB, MB, 10 * MB, 10 * MB]), None);
    }

    #[test]
    fn sizes_are_easy_to_read() {
        assert_eq!(size(150 * 1024), "150 KB");
        assert_eq!(size(3 * MB / 2), "1.5 MB");
        assert_eq!(size(30 * 1024 * MB), "30 GB");
    }
}
