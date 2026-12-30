//! Saves the log of a build while it runs.

use std::{collections::BTreeMap, time::Duration};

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
        Ok(Self { log: BuildLog::new(sender.clone(), hidden), sender, saving })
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

    /// Waits until everything is saved.
    pub async fn finish(self) {
        drop((self.log, self.sender));
        self.saving.await.ok();
    }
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
