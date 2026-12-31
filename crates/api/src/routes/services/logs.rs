//! The log of an app, from the container that visitors see.

use std::{
    pin::Pin,
    time::{Duration, Instant},
};

use axum::{
    extract::{FromRequestParts, Path, State},
    http::request::Parts,
    response::{
        Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{Stream, StreamExt, stream};
use podnest_actions::areas::{
    deploys::{Hidden, hidden_of_deploy},
    services::Found,
};
use podnest_core::{Error, LogLine, OrInternal, Result};
use podnest_db::kinds::ServiceKind;
use tokio::time::{sleep, timeout};

use crate::{ApiError, AppState, Caller};

const FIRST_LINES: u32 = 1000;
/// How soon a new version is followed, or a container that was away.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// Someone who may not read the log any more must not go on reading it.
const ASK_AGAIN_EVERY: Duration = Duration::from_secs(15);

/// The log of an app as it is written
///
/// Server-sent events, each with a `LogLine` and an `id`. It starts with about the last 1,000
/// lines, or after the one in `Last-Event-ID`, and goes on with the next version after a deploy.
#[utoipa::path(get, path = "/services/{id}/logs", operation_id = "get_services_id_logs",
    params(("id" = String, Path)),
    responses((status = 200, body = LogLine, content_type = "text/event-stream")))]
pub async fn logs(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    parts: Parts,
) -> Result<Sse<impl Stream<Item = Result<Event>>>, ApiError> {
    let place = parts.headers.get("last-event-id");
    let place = place.and_then(|id| Position::read(id.to_str().ok()?)).unwrap_or_default();
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    caller.require("logs.read", &found.target())?;
    if found.service.kind != ServiceKind::App {
        return Err(Error::NotBuiltYet.into());
    }
    let mut log = Log {
        state,
        parts,
        id,
        source: found.service.slug,
        server_id: found.service.server_id,
        place,
        lines: None,
        asked: Instant::now(),
        looked: Instant::now(),
    };
    // A person learns at once that engine does not answer. Later, it may only be restarting.
    log.open(found.service.live_deploy_id).await?;

    let events = stream::unfold(Some(log), |log| async move {
        let mut log = log?;
        match log.next().await {
            Ok(event) => Some((Ok(event), Some(log))),
            // The connection closes. Whoever asks again gets the reason.
            Err(error) => {
                if matches!(error, Error::Internal(_)) {
                    tracing::error!("the log of an app breaks off: {error}");
                }
                Some((Err(error), None))
            }
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

/// Where a reader is: how many lines of one moment they have, in the log of one deploy.
#[derive(Clone, Debug, Default, PartialEq)]
struct Position {
    deploy: String,
    at_ms: i64,
    count: usize,
}

impl Position {
    fn read(id: &str) -> Option<Self> {
        let mut parts = id.split('.');
        let place = Self {
            deploy: parts.next()?.to_owned(),
            at_ms: parts.next()?.parse().ok()?,
            count: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(place)
    }

    fn id(&self) -> String {
        format!("{}.{}.{}", self.deploy, self.at_ms, self.count)
    }

    fn add(&mut self, line: &LogLine) {
        if line.at_ms > self.at_ms {
            (self.at_ms, self.count) = (line.at_ms, 1);
        } else if line.at_ms == self.at_ms {
            self.count += 1;
        }
    }
}

struct Lines {
    stream: Pin<Box<dyn Stream<Item = Result<LogLine>> + Send>>,
    /// Only what was there already. The new ones come next.
    old: bool,
    /// How many lines of the moment in `place` the reader has already.
    skip: usize,
    /// The secret values that this version was started with.
    hidden: Hidden,
}

struct Log {
    state: AppState,
    parts: Parts,
    /// The service.
    id: String,
    /// The name people know, instead of the container's.
    source: String,
    server_id: String,
    place: Position,
    lines: Option<Lines>,
    asked: Instant,
    looked: Instant,
}

impl Log {
    /// Waits for the next line. It never ends by itself, because an app may start again.
    async fn next(&mut self) -> Result<Event> {
        loop {
            if self.asked.elapsed() >= ASK_AGAIN_EVERY {
                let caller = Caller::from_request_parts(&mut self.parts, &self.state).await;
                let found = self.find().await?;
                caller.map_err(|error| error.0)?.require("logs.read", &found.target())?;
                self.asked = Instant::now();
            }
            if self.looked.elapsed() >= LOOK_EVERY {
                let service = self.find().await?.service;
                let live = service.live_deploy_id;
                self.server_id = service.server_id;
                let same = live.as_ref().is_none_or(|live| *live == self.place.deploy);
                if (self.lines.is_none() || !same)
                    && let Err(error) = self.open(live).await
                {
                    tracing::debug!("the log of {} waits: {error}", self.id);
                }
                self.looked = Instant::now();
            }
            let Some(lines) = &mut self.lines else {
                sleep(LOOK_EVERY.saturating_sub(self.looked.elapsed())).await;
                continue;
            };
            match timeout(LOOK_EVERY, lines.stream.next()).await {
                Err(_) => {}
                Ok(Some(Ok(mut line))) => {
                    if lines.skip > 0 && line.at_ms == self.place.at_ms {
                        lines.skip -= 1;
                        continue;
                    }
                    lines.skip = 0;
                    self.place.add(&line);
                    line.source.clone_from(&self.source);
                    line.text = lines.hidden.hide(&line.text);
                    return Event::default().id(self.place.id()).json_data(line).internal();
                }
                Ok(end) => {
                    let old = lines.old;
                    self.lines = None;
                    // The new lines, right after the old ones. If the container stopped or engine
                    // is away, the next look tries again.
                    if old && end.is_none() {
                        let deploy = self.place.deploy.clone();
                        if let Err(error) = self.open(Some(deploy)).await {
                            tracing::debug!("the log of {} waits: {error}", self.id);
                        }
                    }
                }
            }
        }
    }

    async fn find(&mut self) -> Result<Found> {
        Found::find_active(self.state.cx.db.read(), &self.id).await
    }

    /// Goes on where the reader is, or starts with the last lines of another deploy. Without a
    /// container there is nothing to read yet.
    async fn open(&mut self, live: Option<String>) -> Result<()> {
        self.lines = None;
        let Some(live) = live else { return Ok(()) };
        // Without them, no line may be shown.
        let hidden = hidden_of_deploy(&self.state.cx, &live).await?;
        let engine = &self.state.engine;
        let known = live == self.place.deploy;
        let stream: Result<Pin<Box<dyn Stream<Item = _> + Send>>> = if known {
            engine
                .logs(&self.server_id, &live, self.place.at_ms)
                .await
                .map(|lines| Box::pin(lines) as _)
        } else {
            engine
                .last_logs(&self.server_id, &live, FIRST_LINES)
                .await
                .map(|lines| Box::pin(lines) as _)
        };
        let stream = match stream {
            Ok(stream) => stream,
            Err(Error::NotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        if !known {
            self.place = Position { deploy: live, ..Position::default() };
        }
        self.lines = Some(Lines { stream, old: !known, skip: self.place.count, hidden });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_is_read_back() {
        let place = Position { deploy: "dep_1".into(), at_ms: 12, count: 3 };
        assert_eq!(Position::read(&place.id()), Some(place));
        for wrong in ["", "dep_1", "dep_1.x.1", "dep_1.1.1.1"] {
            assert_eq!(Position::read(wrong), None, "{wrong}");
        }
    }
}
