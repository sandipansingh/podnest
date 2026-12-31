//! Request logs and visitor counts, for the apps where somebody switched them on.
//!
//! Caddy writes one line for each request to its own output, already without anything private (see
//! `caddy.rs`). While at least one app has its log on, one reader for each server follows that
//! output and saves the lines in batches. With none on, Caddy writes nothing and nothing runs here.
//!
//! After a restart the reader goes back to the last line it saved, so an update loses nothing.
//! Docker keeps the newest 30 MB of Caddy's output, for however long that takes, also after the log
//! is switched off. If more comes in than can be saved, the oldest lines are lost, and the sites do
//! not wait for the reader. They do wait for Docker to write each line to the disk.

mod caddy;
mod line;
mod save;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::Context;
use bollard::{container::LogOutput, query_parameters::LogsOptionsBuilder};
use futures_util::{StreamExt, future::join_all, stream::BoxStream};
use podnest_actions::areas::request_logs::{KEEP_REQUESTS, all_on};
use podnest_core::{OrInternal, Result, Stream};
use podnest_db::{
    entities::{request_logs, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use tokio::time::{interval, sleep};
use tokio_util::sync::CancellationToken;

pub(crate) use caddy::{NAME, logging, server_logs, skip, steps};
use line::Line;

use crate::{Engine, host::logs::Lines, routes::Caddy, work::Every};

inventory::submit! {
    Every { name: "request_logs", seconds: 5, run: |engine| Box::pin(follow_all(engine)) }
}

inventory::submit! {
    Every {
        name: "request_logs.tidy",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move {
            save::tidy(&engine.cx.db, engine.cx.clock.now_ms()).await?;
            save::forget_deleted(&engine.cx.db).await
        }),
    }
}

const SAVE_EVERY: Duration = Duration::from_secs(5);
/// How many lines wait in memory at most. Each is a few KB.
const BATCH: usize = 500;
/// After so many new requests, an app may have too many.
const SHORTEN_AFTER: u64 = 10_000;
const TRY_AGAIN: Duration = Duration::from_secs(30);
/// How far back to look when nothing was saved yet.
const FIRST_MS: i64 = 60 * 60 * 1000;
/// Docker's time of a line can differ a little from Caddy's.
const OVERLAP_MS: i64 = 2000;

/// The apps whose log is on, by server.
type On = BTreeMap<String, Vec<String>>;

async fn on(engine: &Engine) -> Result<On> {
    let db = engine.cx.db.read();
    let ids = all_on(db).await?;
    let mut on = On::new();
    if ids.is_empty() {
        return Ok(on);
    }
    let rows = services::Entity::find()
        .filter(services::Column::Id.is_in(ids))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Id);
    for row in rows.all(db).await? {
        on.entry(row.server_id).or_default().push(row.id);
    }
    Ok(on)
}

/// Follows the log of each server until the servers that need it are others.
async fn follow_all(engine: Arc<Engine>) -> Result<()> {
    let at_start = on(&engine).await?;
    if at_start.is_empty() {
        return Ok(());
    }
    let stop = CancellationToken::new();
    let readers = join_all(at_start.iter().map(|(server_id, apps)| {
        let (engine, stop) = (&engine, &stop);
        async move {
            while !stop.is_cancelled() {
                // It also ends when Caddy stops, such as during an update.
                if let Err(error) = follow(engine, server_id, apps, stop).await {
                    tracing::warn!("the request log of the server {server_id} stopped: {error}");
                    stop.run_until_cancelled(sleep(TRY_AGAIN)).await;
                }
                stop.run_until_cancelled(sleep(SAVE_EVERY)).await;
            }
        }
    }));
    let changed = async {
        loop {
            sleep(SAVE_EVERY).await;
            match on(&engine).await {
                Ok(now) if now.keys().eq(at_start.keys()) => {}
                Ok(_) => break,
                Err(error) => tracing::warn!("which request logs are on: {error}"),
            }
        }
        stop.cancel();
    };
    tokio::join!(readers, changed);
    Ok(())
}

/// Reads what one server's Caddy writes until `stop`, or until that Caddy stops.
async fn follow(
    engine: &Engine,
    server_id: &str,
    apps: &[String],
    stop: &CancellationToken,
) -> Result<()> {
    let cx = &engine.cx;
    let newest: Option<i64> = request_logs::Entity::find()
        .select_only()
        .column(request_logs::Column::At)
        .filter(request_logs::Column::ServiceId.is_in(apps))
        .order_by_desc(request_logs::Column::At)
        .limit(1)
        .into_tuple()
        .one(cx.db.usage())
        .await?;
    let since = newest.map_or(cx.clock.now_ms() - FIRST_MS, |at| at - OVERLAP_MS);
    let mut said = said(&engine.caddy(server_id).await?, since)?;

    let mut lines = Lines::new(caddy::NAME.to_owned(), since);
    let mut due = interval(SAVE_EVERY);
    let mut batch = Vec::new();
    let mut new: BTreeMap<String, u64> = BTreeMap::new();
    loop {
        let (more, ended) = tokio::select! {
            message = said.next() => match message {
                Some(message) => {
                    let message = message.context("Caddy's output").internal()?.into_bytes();
                    let line = lines.add(Stream::Out, &message);
                    batch.extend(line.and_then(|line| Line::read(&line.text)));
                    (batch.len() < BATCH, false)
                }
                None => (false, true),
            },
            _ = due.tick() => (false, false),
            () = stop.cancelled() => (false, true),
        };
        if more {
            continue;
        }
        for line in &batch {
            *new.entry(line.service.clone()).or_default() += 1;
        }
        save::save(&cx.db, std::mem::take(&mut batch)).await?;
        for (service_id, count) in &mut new {
            if *count >= SHORTEN_AFTER {
                save::shorten(&cx.db, service_id, KEEP_REQUESTS).await?;
                *count = 0;
            }
        }
        if ended {
            return Ok(());
        }
    }
}

/// What Caddy writes from then on. `Host::logs` cannot tell, because it only knows the containers of
/// apps. Caddy's own messages go to the other stream, so they are left out here.
fn said(
    caddy: &Caddy,
    since_ms: i64,
) -> Result<BoxStream<'static, std::result::Result<LogOutput, bollard::errors::Error>>> {
    let options = LogsOptionsBuilder::default()
        .stdout(true)
        .timestamps(true)
        .since(i32::try_from(since_ms.max(0) / 1000).unwrap_or(i32::MAX))
        .follow(true)
        .build();
    Ok(caddy.docker()?.logs(caddy.container(), Some(options)).boxed())
}
