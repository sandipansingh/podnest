//! The command that runs once in a version right after it went live, such as to fill a cache or to
//! tell a search engine.
//!
//! It runs inside the app's container, as a scheduled job does. The version stays live whatever it
//! does. It never starts a second time: if Podnest stops meanwhile, the deploy is already over, and
//! the command goes on alone.

use std::time::Duration;

use podnest_actions::areas::{
    crons::Owner,
    deploys::AFTER_FAILED,
    services::{AppSettings, Found},
};
use podnest_core::{Error, Result, Stream};
use podnest_db::{
    entities::deploys,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};
use tokio::{io::AsyncReadExt, time::sleep};
use tokio_util::sync::CancellationToken;

use super::log::Writer;
use crate::{
    Engine,
    build::output::BuildLog,
    crons::{output::Output, place::Place},
};

/// The next deploy of the app waits for it.
const LONGEST: Duration = Duration::from_secs(60 * 60);
const LAST_LINES: usize = 10;

pub(super) async fn run(
    engine: &Engine,
    row: &deploys::Model,
    log: &Writer,
    stop: &CancellationToken,
) {
    let result = async {
        let Some(command) = AppSettings::read(&row.settings.0)?.after_live_command else {
            return Ok(());
        };
        let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
        // The command would run in that one.
        if found.service.live_deploy_id.as_ref() != Some(&row.id) {
            log.say("Another version is live by now, so the command after going live does not run")
                .await;
            return Ok(());
        }
        log.say("Running the command after going live").await;
        // It builds nothing any more, so the next app gets its place.
        let work = in_app(engine, found, row, &command, stop);
        let (output, ended) = engine.checking.during(&row.id, work).await?;
        let lines = BuildLog::new(log.sender(), &Default::default());
        for line in output.lines() {
            lines.line("after", Stream::Out, line).await;
        }
        let why = match ended {
            Ended::With(0) => {
                log.say("The command after going live is done").await;
                return Ok(());
            }
            Ended::With(code) => format!("with exit code {code}"),
            Ended::CutOff => "because it was cut off, such as by a stop of the app".to_owned(),
            Ended::TooLate => "because it did not end within an hour. It was stopped".to_owned(),
            Ended::Stopped => "because the deploy was stopped".to_owned(),
        };
        let mut reason = format!("{AFTER_FAILED} {why}. This version stays live.");
        let last: Vec<_> = output.lines().rev().take(LAST_LINES).collect();
        if !last.is_empty() {
            reason.push_str(" Its last lines:");
            for line in last.into_iter().rev() {
                reason.push('\n');
                reason.extend(line.chars().take(500));
            }
        }
        Err(Error::conflict(reason))
    };
    let Err(error) = result.await else { return };
    if let Error::Internal(cause) = &error {
        tracing::error!("the command after {} went live: {cause:#}", row.id);
    }
    let mut reason = error.public_message();
    if !reason.starts_with(AFTER_FAILED) {
        reason = format!("{AFTER_FAILED}: {reason} This version stays live.");
    }
    log.say(&reason).await;
    if let Err(error) = save(engine, &row.id, reason).await {
        tracing::warn!("nobody sees that the command of {} failed: {error}", row.id);
    }
}

enum Ended {
    With(i64),
    CutOff,
    TooLate,
    Stopped,
}

/// Returns what it wrote, without secrets, and how it ended.
async fn in_app(
    engine: &Engine,
    found: Found,
    row: &deploys::Model,
    command: &str,
    stop: &CancellationToken,
) -> Result<(String, Ended)> {
    let place = Place::of(engine, &Owner::Service(Box::new(found)), None, None).await?;
    let mut hidden = place.secrets().await?;
    hidden.extend(super::values(&super::open_env(&engine.cx, row)?));
    let mut output = Output::new(&row.id);
    let mut reader = place.start(&row.id, command).await?;
    let read = async {
        let mut buffer = vec![0; 16 * 1024];
        loop {
            match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => return Ended::CutOff,
                Ok(count) => {
                    if let Some(code) = output.push(&buffer[..count]) {
                        return Ended::With(code);
                    }
                }
            }
        }
    };
    let ended = tokio::select! {
        ended = read => ended,
        () = stop.cancelled() => Ended::Stopped,
        () = sleep(LONGEST) => Ended::TooLate,
    };
    if !matches!(ended, Ended::With(_)) {
        // Only the connection may be gone, and it must not go on beside the next one.
        place.stop(&row.id).await?;
    }
    Ok((output.finish(&hidden), ended))
}

async fn save(engine: &Engine, id: &str, reason: String) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    deploys::Entity::update_many()
        .set(deploys::ActiveModel { reason: Set(Some(reason)), ..Default::default() })
        .filter(deploys::Column::Id.eq(id))
        // It can have been undone by now, which says more.
        .filter(deploys::Column::Reason.is_null())
        .exec(&*tx)
        .await?;
    tx.commit().await
}
