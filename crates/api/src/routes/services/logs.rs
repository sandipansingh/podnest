//! The log of an app, from the container that visitors see, of one service of a Compose project, or of
//! a database.

use std::{
    collections::VecDeque,
    pin::Pin,
    time::{Duration, Instant},
};

use axum::{
    extract::{FromRequestParts, Path, State},
    http::request::Parts,
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{Stream, StreamExt, stream};
use podnest_actions::{
    ActorKind,
    areas::{
        compose::StackSettings,
        databases,
        deploys::{Hidden, hidden_of_deploy, hidden_of_service},
        services::Found,
        swarm,
    },
};
use podnest_core::{Error, LogLine, OrInternal, Result};
use podnest_db::{
    entities::{deploys, services},
    kinds::{DeployState, ServiceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use serde::Deserialize;
use tokio::time::{sleep, timeout};
use utoipa::IntoParams;

use crate::{ApiError, AppState, Caller, Query, answer, engine_client::ON_SWARM};

const FIRST_LINES: u32 = 1000;
/// A browser keeps 50,000, so new lines still fit. `MOST` in dashboard/src/areas/logs/start.ts.
const MOST_LINES: u32 = 40_000;
/// Handled together at most. A line can have 256 KB.
const MOST_AT_ONCE: usize = 50;
/// The secret values of so many versions are hidden in the log of a Compose project.
const NEWEST_HIDDEN: u64 = 10;
/// How soon a new version is followed, or a container that was away.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// Someone who may not read the log any more must not go on reading it.
const ASK_AGAIN_EVERY: Duration = Duration::from_secs(15);

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Which {
    /// Only for a Compose project, and needed there: the name of the service in its file
    service: Option<String>,
    /// Only for an app with several copies: the number of one, from 1 on. Without it, the first
    copy: Option<u16>,
    /// How many of the last lines to start with, from 1 to 40,000. Without it, 1,000
    #[param(minimum = 1, maximum = 40_000)]
    lines: Option<u32>,
}

/// The log of an app or a database as it is written
///
/// Server-sent events, each with a `LogLine` and an `id`. It starts with about the last 1,000
/// lines, or as many as `lines` says, or after the one in `Last-Event-ID`, and goes on with the
/// next version after a deploy.
///
/// A database writes data of failed queries to its log, so that one needs `databases.update` as
/// well, and an AI cannot read it.
#[utoipa::path(get, path = "/services/{id}/logs", operation_id = "get_services_id_logs",
    params(("id" = String, Path), Which),
    responses((status = 200, body = LogLine, content_type = "text/event-stream")))]
pub async fn logs(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(which): Query<Which>,
    parts: Parts,
) -> Result<Response, ApiError> {
    let place = parts.headers.get("last-event-id");
    let place = place.and_then(|id| Position::read(id.to_str().ok()?)).unwrap_or_default();
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    may_read(&caller, &found)?;
    let first = which.lines.unwrap_or(FIRST_LINES);
    if !(1..=MOST_LINES).contains(&first) {
        return Err(Error::invalid("lines", "Choose from 1 to 40,000 lines.").into());
    }
    let is_database = found.service.kind == ServiceKind::Database;
    if is_database {
        if caller.actor.kind == ActorKind::Mcp {
            let message = "An AI cannot read the log of a database, because it can hold its data.";
            return Ok(answer::error(403, "forbidden", message, None));
        }
        if databases::connection(state.cx.db.read(), &id).await?.1.is_file {
            return Err(Error::conflict("This database is a file, so it writes no log.").into());
        }
    }
    let part = match found.service.kind {
        ServiceKind::App | ServiceKind::Database => None,
        ServiceKind::Compose | ServiceKind::Template => {
            Some(which.service.ok_or_else(|| choose_one(&state, &found.service))?)
        }
    };
    let mut log = Log {
        state,
        parts,
        id,
        source: part.clone().unwrap_or_else(|| found.service.slug.clone()),
        part,
        copy: which.copy.unwrap_or(1).max(1),
        first,
        database: is_database.then_some(found.service.slug),
        server_id: String::new(),
        place,
        lines: None,
        hidden: Vec::new(),
        asked: Instant::now(),
        looked: Instant::now(),
    };
    log.server_id = log.place_of(&found.service.server_id).await?;
    // A person learns at once that engine does not answer. Later, it may only be restarting.
    log.open(log.container(found.service.live_deploy_id)).await?;

    let events = stream::unfold(Some(log), |log| async move {
        let mut log = log?;
        match log.next().await {
            Ok(event) => Some((Ok(event), Some(log))),
            // The connection closes. Whoever asks again gets the reason.
            Err(error) => {
                if matches!(error, Error::Internal(_)) {
                    tracing::error!("the log of a service breaks off: {error}");
                }
                Some((Err(error), None))
            }
        }
    });
    let events = Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)));
    Ok(events.into_response())
}

fn may_read(caller: &Caller, found: &Found) -> Result<()> {
    let target = found.target();
    caller.require("logs.read", &target)?;
    if found.service.kind == ServiceKind::Database {
        caller.require("databases.update", &target)?;
    }
    Ok(())
}

fn choose_one(state: &AppState, service: &services::Model) -> Error {
    let settings = StackSettings::read(&service.settings.0);
    let names = settings.and_then(|settings| settings.names(&state.cx, &service.id));
    let names = names.unwrap_or_default();
    let which = if names.is_empty() { String::new() } else { format!(": {}", names.join(", ")) };
    Error::invalid("service", format!("Choose one of the services in the Compose file{which}."))
}

/// Where a reader is: how many lines of one moment they have, in the log of one container.
#[derive(Clone, Debug, Default, PartialEq)]
struct Position {
    /// An app's has the ID of its deploy. One of a project is the same in every version, and so is
    /// a database's.
    container: String,
    at_ms: i64,
    count: usize,
}

impl Position {
    fn read(id: &str) -> Option<Self> {
        let mut parts = id.split('.');
        let place = Self {
            container: parts.next()?.to_owned(),
            at_ms: parts.next()?.parse().ok()?,
            count: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(place)
    }

    fn id(&self) -> String {
        format!("{}.{}.{}", self.container, self.at_ms, self.count)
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
    stream: Pin<Box<dyn Stream<Item = Vec<Result<LogLine>>> + Send>>,
    /// Read, but not shown yet.
    ready: VecDeque<Result<LogLine>>,
    /// Only what was there already. The new ones come next.
    old: bool,
    /// How many lines of the moment in `place` the reader has already.
    skip: usize,
}

struct Log {
    state: AppState,
    parts: Parts,
    /// The service.
    id: String,
    /// The name in the Compose file, for one service of a project.
    part: Option<String>,
    /// Which copy of an app, from 1 on.
    copy: u16,
    /// How many old lines to start with.
    first: u32,
    /// The container of a database, which has no deploys.
    database: Option<String>,
    /// The name people know, instead of the container's.
    source: String,
    server_id: String,
    place: Position,
    lines: Option<Lines>,
    /// The secret values that this version was started with, or all passwords that a database had
    /// since the reader came.
    hidden: Vec<Hidden>,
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
                may_read(&caller.map_err(|error| error.0)?, &found)?;
                self.asked = Instant::now();
            }
            if self.looked.elapsed() >= LOOK_EVERY {
                let service = self.find().await?.service;
                let live = self.container(service.live_deploy_id);
                self.server_id = self.place_of(&service.server_id).await?;
                let same = live.as_ref().is_none_or(|live| *live == self.place.container);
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
            let next = match lines.ready.pop_front() {
                Some(line) => Ok(Some(line)),
                None => match timeout(LOOK_EVERY, lines.stream.next()).await {
                    Ok(Some(some)) => {
                        lines.ready.extend(some);
                        // Asked after the lines were read, so a password that is new in them is known.
                        self.look_for_passwords().await?;
                        continue;
                    }
                    Ok(None) => Ok(None),
                    Err(late) => Err(late),
                },
            };
            match next {
                Err(_) => {}
                Ok(Some(Ok(mut line))) => {
                    if lines.skip > 0 && line.at_ms == self.place.at_ms {
                        lines.skip -= 1;
                        continue;
                    }
                    lines.skip = 0;
                    self.place.add(&line);
                    line.source.clone_from(&self.source);
                    for hidden in &self.hidden {
                        line.text = hidden.hide(&line.text);
                    }
                    return Event::default().id(self.place.id()).json_data(line).internal();
                }
                Ok(end) => {
                    let old = lines.old;
                    self.lines = None;
                    // The new lines, right after the old ones. If the container stopped or engine
                    // is away, the next look tries again.
                    if old && end.is_none() {
                        let container = self.place.container.clone();
                        if let Err(error) = self.open(Some(container)).await {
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

    /// Where to read: on the server, or on all of those in a Docker Swarm.
    async fn place_of(&mut self, server_id: &str) -> Result<String> {
        if self.part.is_some()
            && let Some(placed) = swarm::placed(self.state.cx.db.read(), &self.id).await?
            && !placed.servers.is_empty()
        {
            return Ok(format!("{ON_SWARM}{}", placed.servers.join(",")));
        }
        Ok(server_id.to_owned())
    }

    /// What to read, if something is live.
    fn container(&self, live_deploy_id: Option<String>) -> Option<String> {
        if self.database.is_some() {
            return self.database.clone();
        }
        live_deploy_id.map(|live| match &self.part {
            Some(part) => format!("{}-{part}", self.id),
            // As in `deploy/copies.rs` in `engine`.
            None if self.copy > 1 => format!("{live}-{}", self.copy),
            None => live,
        })
    }

    /// The password of a database can change while its log is open.
    async fn look_for_passwords(&mut self) -> Result<()> {
        if self.database.is_some() {
            let now = hidden_of_service(&self.state.cx, &self.id).await?;
            if !self.hidden.contains(&now) {
                self.hidden.push(now);
            }
        }
        Ok(())
    }

    async fn hidden(&mut self, container: &str) -> Result<Vec<Hidden>> {
        let cx = &self.state.cx;
        if self.part.is_none() {
            let deploy = container.split('-').next().unwrap_or(container);
            return Ok(vec![hidden_of_deploy(cx, deploy).await?]);
        }
        // A container can be of the live version, or already of one that is about to go live or
        // just failed, or still of the one before. So the values of all of these are hidden.
        let db = cx.db.read();
        let live = Found::find_active(db, &self.id).await?.service.live_deploy_id;
        let own = || {
            deploys::Entity::find()
                .filter(deploys::Column::ServiceId.eq(&self.id))
                .order_by_desc(deploys::Column::Number)
        };
        let moving = [DeployState::Building, DeployState::Starting, DeployState::Checking];
        let moving = own().filter(deploys::Column::State.is_in(moving)).all(db).await?;
        let newest = own().limit(NEWEST_HIDDEN).all(db).await?;
        let mut ids: Vec<_> = moving.into_iter().chain(newest).map(|deploy| deploy.id).collect();
        ids.extend(live);
        ids.sort();
        ids.dedup();
        let mut all = Vec::new();
        for id in ids {
            all.push(hidden_of_deploy(cx, &id).await?);
        }
        Ok(all)
    }

    /// Goes on where the reader is, or starts with the last lines of another container. Without
    /// one there is nothing to read yet.
    async fn open(&mut self, container: Option<String>) -> Result<()> {
        self.lines = None;
        let Some(container) = container else { return Ok(()) };
        // Without them, no line may be shown.
        match self.database {
            Some(_) => self.look_for_passwords().await?,
            None => self.hidden = self.hidden(&container).await?,
        }
        let engine = &self.state.engine;
        let known = container == self.place.container;
        // A name that a person chose. engine checks whose container it is.
        let of = self.database.as_ref().map(|_| &*self.id);
        let stream: Result<Pin<Box<dyn Stream<Item = _> + Send>>> = if known {
            engine
                .logs(&self.server_id, &container, of, self.place.at_ms)
                .await
                .map(|lines| Box::pin(lines) as _)
        } else {
            engine
                .last_logs(&self.server_id, &container, of, self.first)
                .await
                .map(|lines| Box::pin(lines) as _)
        };
        let stream = match stream {
            Ok(stream) => stream,
            Err(Error::NotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        if !known {
            self.place = Position { container, ..Position::default() };
        }
        let stream = Box::pin(stream.ready_chunks(MOST_AT_ONCE));
        let ready = VecDeque::new();
        self.lines = Some(Lines { stream, ready, old: !known, skip: self.place.count });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_is_read_back() {
        let place = Position { container: "dep_1".into(), at_ms: 12, count: 3 };
        assert_eq!(Position::read(&place.id()), Some(place));
        for wrong in ["", "dep_1", "dep_1.x.1", "dep_1.1.1.1"] {
            assert_eq!(Position::read(wrong), None, "{wrong}");
        }
    }
}
