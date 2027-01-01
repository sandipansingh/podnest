//! Saves the log of a build while it runs.

use std::{collections::BTreeMap, sync::OnceLock, time::Duration};

use podnest_core::{LogLine, Result, Secret, Stream, new_id};
use podnest_db::{
    Db,
    entities::build_logs,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use tokio::{sync::mpsc, task::JoinHandle, time::sleep};

use crate::{
    Engine,
    build::{LogSender, output::BuildLog},
    compose::missing,
};

/// Lines that come close together are saved together, so that a build does not keep the database
/// busy.
const COLLECT: Duration = Duration::from_millis(400);
const AT_ONCE: usize = 500;
/// A build that prints without end must not fill the database.
const MOST_LINES: i64 = 50_000;
const LONGEST_LINE: usize = 8 * 1024;

pub struct Writer {
    log: BuildLog,
    parts: OnceLock<Vec<String>>,
    sender: LogSender,
    saving: JoinHandle<()>,
}

impl Writer {
    /// Goes on after the lines of an earlier try.
    pub async fn start(
        engine: &Engine,
        deploy_id: &str,
        hidden: &BTreeMap<String, Secret>,
    ) -> Result<Self> {
        let db = engine.cx.db.clone();
        let last = build_logs::Entity::find()
            .filter(build_logs::Column::DeployId.eq(deploy_id))
            .order_by_desc(build_logs::Column::Sequence)
            .one(db.read())
            .await?;
        let next = last.map_or(1, |last| last.sequence + 1);
        let (sender, lines) = mpsc::channel(1024);
        let saving = tokio::spawn(save_all(db, deploy_id.to_owned(), next, lines));
        let log = BuildLog::new(sender.clone(), hidden);
        Ok(Self { log, parts: OnceLock::new(), sender, saving })
    }

    pub fn sender(&self) -> LogSender {
        self.sender.clone()
    }

    pub async fn say(&self, text: &str) {
        for line in text.lines() {
            self.log.say(line).await;
        }
    }

    pub fn hide(&self, text: &str) -> String {
        self.log.hide(text)
    }

    /// The names of the services in a Compose project. From now on, `hide_in_reason` keeps the one
    /// that a reason is about. Call it only after the file was read, because an error about the
    /// file can start with a value.
    pub fn is_about(&self, parts: impl IntoIterator<Item = String>) {
        self.parts.get_or_init(|| parts.into_iter().collect());
    }

    /// Like `hide`, but the name of the service at the start stays, also if a secret has the same
    /// value. Podnest wrote it there. Everywhere else it is hidden, because there it can be the
    /// secret.
    pub fn hide_in_reason(&self, reason: &str) -> String {
        hide_in_reason(&self.log, self.parts.get().map_or(&[], Vec::as_slice), reason)
    }

    /// Text that came from `hide_in_reason`.
    pub async fn say_hidden(&self, text: &str) {
        for line in text.lines() {
            self.log.say_as_it_is(line).await;
        }
    }

    /// What Podnest does with one service of a project.
    pub async fn say_of(&self, what: &str, part: &str) {
        self.log.say_as_it_is(&format!("{what} {part}")).await;
    }

    /// Waits until everything is saved.
    pub async fn finish(self) {
        drop((self.log, self.sender));
        self.saving.await.ok();
    }
}

fn hide_in_reason(log: &BuildLog, parts: &[String], reason: &str) -> String {
    let hidden = log.hide(reason);
    let (before, rest) = missing::split(reason);
    for part in parts {
        let Some(after) = rest.strip_prefix(part.as_str()) else { continue };
        // A secret can also begin with the name and go on behind it, or end with it.
        if after.starts_with([':', ' '])
            && hidden == [before, part, after].map(|text| log.hide(text)).concat()
        {
            return format!("{}{part}{}", log.hide(before), log.hide(after));
        }
    }
    hidden
}

async fn save_all(db: Db, deploy_id: String, mut next: i64, mut lines: mpsc::Receiver<LogLine>) {
    let mut batch = Vec::new();
    while lines.recv_many(&mut batch, AT_ONCE).await > 0 {
        let first = next;
        batch.retain(|_| {
            next += 1;
            next <= MOST_LINES + 1
        });
        let rows =
            batch.drain(..).zip(first..).map(|(line, sequence)| row(&deploy_id, line, sequence));
        if let Err(error) = save(&db, rows.collect()).await {
            // A build is worth more than its log.
            tracing::warn!("lines of the log of {deploy_id} are lost: {error}");
        }
        sleep(COLLECT).await;
    }
}

fn row(deploy_id: &str, line: LogLine, sequence: i64) -> build_logs::ActiveModel {
    let mut text = line.text;
    if text.len() > LONGEST_LINE {
        text.truncate(text.floor_char_boundary(LONGEST_LINE));
        text.push('…');
    }
    if sequence == MOST_LINES {
        text = "The log is too long. The rest is not shown.".to_owned();
    }
    build_logs::ActiveModel {
        id: Set(new_id("log")),
        deploy_id: Set(deploy_id.to_owned()),
        sequence: Set(sequence),
        at: Set(line.at_ms),
        stream: Set(match line.stream {
            Stream::Out => "out".to_owned(),
            Stream::Err => "err".to_owned(),
            Stream::Podnest => "podnest".to_owned(),
        }),
        // PostgreSQL refuses this character.
        line: Set(text.replace('\0', "")),
    }
}

async fn save(db: &Db, rows: Vec<build_logs::ActiveModel>) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let tx = db.begin_write().await?;
    build_logs::Entity::insert_many(rows).exec_without_returning(&*tx).await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_keeps_its_name_at_the_start_of_a_reason_and_nothing_else_is_shown() {
        let told = |secrets: &[&str], reason: &str| {
            let secrets = secrets.iter().enumerate();
            let secrets = secrets.map(|(n, secret)| (n.to_string(), Secret::from(*secret)));
            let log = BuildLog::new(mpsc::channel(1).0, &secrets.collect());
            hide_in_reason(&log, &["metabase".into(), "metabase-db".into()], reason)
        };
        let missing = "\"./a.yml\" is missing in the project, so there may be an empty folder \
                       instead of the file. ";
        for (secrets, reason, shown) in [
            (&["metabase"][..], "metabase: no metabase here", "metabase: no *** here"),
            (&["metabase"], "metabase was not healthy", "metabase was not healthy"),
            (&["metabase"], "metabase-db: metabase", "metabase-db: ***"),
            (&["metabase", "hunter22"], "metabase: hunter22", "metabase: ***"),
            // Nobody wrote a service's name there.
            (&["metabase"], "The password metabase is wrong", "The password *** is wrong"),
            (&["metabase"], "metabase2: no", "***2: no"),
            // The secret is more than the name.
            (&["metabase:hunter22"], "metabase:hunter22 is wrong", "*** is wrong"),
            (&["metabase: hunter22"], "metabase: hunter22", "***"),
            (&["hunter22"], "other: hunter22", "other: ***"),
        ] {
            assert_eq!(told(secrets, reason), shown);
            assert_eq!(told(secrets, &format!("{missing}{reason}")), format!("{missing}{shown}"));
        }
        // What an app printed cannot pretend to be Podnest's sentence.
        let printed = format!("The app said {missing}metabase: no");
        assert!(told(&["metabase"], &printed).ends_with("***: no"));
    }
}
