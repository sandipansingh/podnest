//! What a backup of a database does not hold. Somebody can make a second database or another user in the
//! same server, and a backup has only the one that Podnest made.

use std::time::Duration;

use podnest_actions::areas::backups::Thing;
use podnest_core::{Error, Result};
use podnest_db::{
    entities::backups,
    kinds::BackupReason,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    },
    values::Json,
};
use podnest_integrations::notifications::{Level, Notice};
use serde_json::json;
use tokio::time::timeout;

use super::{Backups, Source, project::has_files};
use crate::{databases::OpenDatabase, monitoring::trouble::tell};

/// How long a database may take to list it.
const LIST_WITHIN: Duration = Duration::from_secs(120);
/// A backup is done without it, so it does not wait for long.
const NOTE_WITHIN: Duration = Duration::from_secs(20);
const MOST_NAMED: usize = 20;
const LONGEST_NAME: usize = 200;

impl Source {
    /// Each in words, such as `the user reader`.
    pub(super) async fn left_out(&self) -> Result<Vec<String>> {
        let OpenDatabase { engine, spec } = &self.database;
        let Some(command) = engine.left_out(spec) else { return Ok(Vec::new()) };
        let out = timeout(LIST_WITHIN, self.host.exec_with(&spec.name, &command))
            .await
            .map_err(|_| Error::conflict("The database does not say what else is in it."))??;
        if out.exit_code != 0 {
            let reason = self.clean(&String::from_utf8_lossy(&out.err));
            return Err(Error::conflict(format!("Its contents could not be listed: {reason}")));
        }
        let all = String::from_utf8_lossy(&out.out);
        let lines = all.lines().map(str::trim).filter(|line| !line.is_empty());
        Ok(lines.map(str::to_owned).collect())
    }
}

/// The first ones, and how many more there are.
pub(super) fn first(mut all: Vec<String>, most: usize) -> Vec<String> {
    let more = all.len().saturating_sub(most);
    all.truncate(most);
    if more > 0 {
        all.push(format!("{more} more"));
    }
    all
}

/// Such as `the database old, the user reader and 3 more`.
pub(super) fn in_words(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Backups<'_> {
    /// Writes down what the backup that was just made does not hold, and tells the team about what is
    /// new. The backup is good without this, so nothing here makes it fail.
    pub(super) async fn note_left_out(&self, row: &backups::Model) {
        match timeout(NOTE_WITHIN, self.try_note(row)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!("nobody knows what the backup {} leaves out: {error}", row.id);
            }
            Err(_) => tracing::warn!("nobody knows what the backup {} leaves out", row.id),
        }
    }

    async fn try_note(&self, row: &backups::Model) -> Result<()> {
        // One of a project's databases is copied with everything in its server.
        let (Some(id), None) = (&row.service_id, &row.part) else { return Ok(()) };
        if has_files(&self.service(id).await?) {
            return Ok(());
        }
        let mut all = self.source(id).await?.left_out().await?;
        for name in &mut all {
            if let Some((end, _)) = name.char_indices().nth(LONGEST_NAME) {
                name.truncate(end);
                name.push('…');
            }
        }
        let all = first(all, MOST_NAMED);

        let cx = &self.engine.cx;
        let tx = cx.db.begin_write().await?;
        let before = backups::Entity::find()
            .filter(backups::Column::ServiceId.eq(id))
            .filter(backups::Column::Reason.eq(BackupReason::Schedule))
            .filter(backups::Column::LeftOut.is_not_null())
            .filter(backups::Column::Id.ne(&row.id))
            .order_by_desc(backups::Column::Id)
            .one(&*tx)
            .await?;
        let change = backups::ActiveModel {
            id: Set(row.id.clone()),
            left_out: Set(Some(Json(json!(all)))),
            ..Default::default()
        };
        change.update(&*tx).await?;
        let known = before.and_then(|before| before.left_out);
        let is_known = |name: &String| {
            known.as_ref().and_then(|all| all.0.as_array()).is_some_and(|all| {
                // The number of the others may change each day.
                all.iter().any(|known| known == name) || name.ends_with(" more")
            })
        };
        // Whoever starts one by hand sees it in the list.
        if row.reason == BackupReason::Schedule && !all.iter().all(is_known) {
            let thing = Thing::find_saved(&*tx, Some(id), None).await?;
            let notice = Notice {
                event: "backup.incomplete".to_owned(),
                level: Level::Warning,
                title: format!("The backup of {} does not hold everything", thing.name()),
                text: format!(
                    "Somebody made more in this database server than Podnest copies. Not in the \
                     backup: {}. Move it into a database of its own, or copy it yourself.",
                    in_words(&all)
                ),
                facts: Vec::new(),
                url: None,
                at_ms: cx.clock.now_ms(),
            };
            let dashboard = self.engine.config.dashboard_domain.as_deref();
            let about = (Some(&**id), None);
            tell(&tx, &*cx.clock, dashboard, thing.team_id(), about, &notice).await?;
        }
        tx.commit().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_is_cut() {
        let all = |count| (1..=count).map(|n| format!("the user u{n}")).collect::<Vec<_>>();
        assert_eq!(in_words(&first(all(1), 2)), "the user u1");
        assert_eq!(in_words(&first(all(2), 2)), "the user u1 and the user u2");
        assert_eq!(in_words(&first(all(5), 2)), "the user u1, the user u2 and 3 more");
    }
}
