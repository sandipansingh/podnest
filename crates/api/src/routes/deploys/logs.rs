//! The build log of a deploy, as it is written.
//!
//! `engine` saves it in the database, so it is read from there, and an old log is still complete
//! when `engine` is away.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use axum::{
    extract::{Path, State},
    http::request::Parts,
    response::{
        Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{Stream, stream};
use podnest_actions::areas::{
    deploys::{RUNNING, deploy_group},
    services::Found,
};
use podnest_core::{Error, LogLine, OrInternal, Result, Stream as Output};
use podnest_db::{
    entities::{build_logs, deploys, jobs},
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};

use crate::{ApiError, AppState, Caller};

const LOOK_EVERY: Duration = Duration::from_millis(500);
/// Someone who may not read the log any more must not go on reading it.
const ASK_AGAIN_EVERY: Duration = Duration::from_secs(15);
const AT_ONCE: u64 = 500;

/// The build log as it is written
///
/// Server-sent events, each with a `LogLine` and an `id`. `Last-Event-ID` continues after a line.
/// When the log is complete, the event `end` follows.
#[utoipa::path(get, path = "/deploys/{id}/logs", operation_id = "get_deploys_id_logs",
    params(("id" = String, Path)),
    responses((status = 200, body = LogLine, content_type = "text/event-stream")))]
pub async fn logs(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    parts: Parts,
) -> Result<Sse<impl Stream<Item = Result<Event>>>, ApiError> {
    let last = parts.headers.get("last-event-id");
    let last = last.and_then(|id| id.to_str().ok()?.parse().ok()).unwrap_or(0);
    let log = Log { state, parts, id, last, asked: Instant::now() };
    log.allowed(&caller).await?;

    // The lines that were read, and the log as long as more can come.
    let events = stream::unfold((VecDeque::new(), Some(log)), |(mut ready, mut log)| async move {
        loop {
            if let Some(event) = ready.pop_front() {
                return Some((Ok(event), (ready, log)));
            }
            match log.as_mut()?.read().await {
                Ok(Read::Lines(events)) => ready = events,
                Ok(Read::Nothing) => tokio::time::sleep(LOOK_EVERY).await,
                Ok(Read::End) => {
                    log = None;
                    ready.push_back(Event::default().event("end").data("{}"));
                }
                // The connection closes. Whoever asks again gets the reason.
                Err(error) => {
                    if matches!(error, Error::Internal(_)) {
                        tracing::error!("a build log breaks off: {error}");
                    }
                    return Some((Err(error), (ready, None)));
                }
            }
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

enum Read {
    Lines(VecDeque<Event>),
    Nothing,
    End,
}

struct Log {
    state: AppState,
    parts: Parts,
    /// The deploy.
    id: String,
    /// The number of the last line that was sent.
    last: i64,
    asked: Instant,
}

impl Log {
    async fn allowed(&self, caller: &Caller) -> Result<()> {
        let db = self.state.cx.db.read();
        let missing = || Error::not_found("deploy");
        let deploy = self.deploy().await?;
        let found = Found::find_active(db, &deploy.service_id).await.map_err(|_| missing())?;
        caller.require("logs.read", &found.place.target("deploy", &self.id))
    }

    async fn deploy(&self) -> Result<deploys::Model> {
        let deploy = deploys::Entity::find_by_id(&self.id).one(self.state.cx.db.read()).await?;
        deploy.ok_or_else(|| Error::not_found("deploy"))
    }

    async fn read(&mut self) -> Result<Read> {
        use axum::extract::FromRequestParts;

        if self.asked.elapsed() >= ASK_AGAIN_EVERY {
            let caller = Caller::from_request_parts(&mut self.parts, &self.state).await;
            self.allowed(&caller.map_err(|error| error.0)?).await?;
            self.asked = Instant::now();
        }
        // Before the lines, so that none can come in between.
        let complete = self.complete().await?;
        let rows = build_logs::Entity::find()
            .filter(build_logs::Column::DeployId.eq(&self.id))
            .filter(build_logs::Column::Sequence.gt(self.last))
            .order_by_asc(build_logs::Column::Sequence)
            .limit(AT_ONCE)
            .all(self.state.cx.db.read())
            .await?;
        if rows.is_empty() {
            return Ok(if complete { Read::End } else { Read::Nothing });
        }
        self.last = rows.last().map_or(self.last, |row| row.sequence);
        Ok(Read::Lines(rows.into_iter().map(event).collect::<Result<_>>()?))
    }

    /// Whether no more lines can come. A deploy is over a moment before its last lines are saved,
    /// so its job counts too.
    async fn complete(&self) -> Result<bool> {
        let deploy = self.deploy().await?;
        if RUNNING.contains(&deploy.state) {
            return Ok(false);
        }
        let open = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(deploy_group(&deploy.service_id)))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .all(self.state.cx.db.read())
            .await?;
        Ok(open.iter().all(|job| job.payload.0["deploy_id"] != *self.id))
    }
}

fn event(row: build_logs::Model) -> Result<Event> {
    let (stream, source) = match row.stream.as_str() {
        "podnest" => (Output::Podnest, "podnest"),
        "err" => (Output::Err, "build"),
        _ => (Output::Out, "build"),
    };
    let line = LogLine { at_ms: row.at, source: source.to_owned(), stream, text: row.line };
    Event::default().id(row.sequence.to_string()).json_data(line).internal()
}
