//! Tells `web` what the copies of a project do on all of its servers, and gives their logs as one.
//! `web` decides who may ask, and knows the servers from the database.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::{
    StreamExt,
    future::join_all,
    stream::{self, BoxStream},
};
use podnest_actions::areas::{compose::PartNow, swarm::OnServer};
use podnest_core::{Error, LogLine, Result};
use serde::Deserialize;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::SWARM;
use crate::{
    compose::{COMPOSE, part_state},
    deploy::SERVICE,
    host::{ContainerState, Host},
    monitoring::Hosts,
    start::{refusal, to_json},
};

/// How soon the log of a new copy is read too.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// A server that is away must not hold up the others.
const LONGEST_LOOK: Duration = Duration::from_secs(10);
/// Of those that ended, only the newest are worth reading.
const MOST_READ: usize = 20;

struct Look {
    servers: Arc<dyn Hosts>,
    stop: CancellationToken,
}

pub fn routes(servers: Arc<dyn Hosts>, stop: CancellationToken) -> Router {
    Router::new()
        .route("/swarm/{servers}/{service}", get(parts))
        .route("/swarm/{servers}/containers/{name}/logs", get(logs))
        .with_state(Arc::new(Look { servers, stop }))
}

/// Every server with its containers in the Swarm. `None` for one that does not answer.
async fn everywhere(
    look: &Look,
    servers: &str,
) -> Vec<(String, Option<(Arc<dyn Host>, Vec<ContainerState>)>)> {
    join_all(servers.split(',').map(async |id| {
        let asked = timeout(LONGEST_LOOK, async {
            let host = look.servers.host(id).await?;
            let mut all = host.list().await?;
            all.retain(|state| label(state, SWARM).is_some());
            Ok::<_, Error>((host, all))
        });
        let answer = match asked.await {
            Ok(Ok(answer)) => Some(answer),
            Ok(Err(error)) => {
                tracing::debug!("{id} does not say what runs in its Swarm: {error}");
                None
            }
            Err(_) => None,
        };
        (id.to_owned(), answer)
    }))
    .await
}

/// An image can bring our labels, but only without a value.
fn label<'a>(state: &'a ContainerState, name: &str) -> Option<&'a str> {
    state.labels.get(name).map(String::as_str).filter(|value| !value.is_empty())
}

async fn parts(
    State(look): State<Arc<Look>>,
    Path((servers, service)): Path<(String, String)>,
) -> Json<Vec<OnServer>> {
    let all = everywhere(&look, &servers).await;
    let show = |(server_id, answer): (String, Option<(_, Vec<ContainerState>)>)| OnServer {
        server_id,
        parts: answer.map(|(_, all)| {
            newest(all.iter().filter(|state| label(state, SERVICE) == Some(&*service)))
        }),
    };
    Json(all.into_iter().map(show).collect())
}

/// Every copy that runs. Of a service without one, only the newest container, because a Swarm keeps
/// some that ended. Docker lists the newest first.
fn newest<'a>(all: impl Iterator<Item = &'a ContainerState>) -> Vec<PartNow> {
    let mut by_name: BTreeMap<&str, Vec<&ContainerState>> = BTreeMap::new();
    for state in all {
        if let Some(name) = label(state, COMPOSE) {
            by_name.entry(name).or_default().push(state);
        }
    }
    let mut parts = Vec::new();
    for (name, all) in by_name {
        let runs: Vec<_> = all.iter().filter(|state| state.running || state.restarting).collect();
        let shown = if runs.is_empty() { all.iter().take(1).collect() } else { runs };
        parts.extend(shown.into_iter().map(|state| PartNow {
            name: name.to_owned(),
            state: part_state(state),
            exit_code: state.exit_code,
            restarts: state.restarts,
        }));
    }
    parts
}

#[derive(Deserialize)]
struct LogQuery {
    #[serde(default)]
    since_ms: i64,
    /// Only this many of the newest lines, and no waiting.
    last: Option<u32>,
}

async fn logs(
    State(look): State<Arc<Look>>,
    Path((servers, name)): Path<(String, String)>,
    Query(query): Query<LogQuery>,
) -> Response {
    let lines = match query.last {
        Some(last) => last_lines(&look, &servers, &name, last).await,
        None => follow(&look, &servers, &name, query.since_ms).await,
    };
    let lines = match lines {
        Ok(lines) => lines,
        Err(error) => return refusal(&error),
    };
    let body = lines.map(to_json).take_until(look.stop.clone().cancelled_owned());
    ([(header::CONTENT_TYPE, "application/x-ndjson")], Body::from_stream(body)).into_response()
}

struct Copy {
    host: Arc<dyn Host>,
    id: String,
    runs: bool,
}

async fn copies(look: &Look, servers: &str, name: &str) -> Result<Vec<Copy>> {
    let mut copies = Vec::new();
    for (_, answer) in everywhere(look, servers).await {
        let Some((host, all)) = answer else { continue };
        let own = all.iter().filter(|state| label(state, SWARM) == Some(name)).take(MOST_READ);
        copies.extend(own.map(|state| Copy {
            host: host.clone(),
            id: state.id.clone(),
            runs: state.running,
        }));
    }
    if copies.is_empty() { Err(Error::not_found("container")) } else { Ok(copies) }
}

type Lines = BoxStream<'static, Result<LogLine>>;

/// The newest lines of all copies, by their time.
async fn last_lines(look: &Look, servers: &str, name: &str, last: u32) -> Result<Lines> {
    let mut all = Vec::new();
    for copy in copies(look, servers, name).await? {
        match copy.host.last_logs(&copy.id, last).await {
            Ok(lines) => all.extend(lines.collect::<Vec<_>>().await.into_iter().flatten()),
            Err(error) => tracing::debug!("the log of {} cannot be read: {error}", copy.id),
        }
    }
    all.sort_by_key(|line| line.at_ms);
    let too_many = all.len().saturating_sub(last as usize);
    Ok(stream::iter(all.into_iter().skip(too_many).map(Ok)).boxed())
}

/// The lines of all copies as they come. It ends when there are other copies than at its start, and
/// `web` then asks again from the last line on.
async fn follow(look: &Arc<Look>, servers: &str, name: &str, since_ms: i64) -> Result<Lines> {
    let copies = copies(look, servers, name).await?;
    let mut lines: Vec<Lines> = Vec::new();
    for copy in &copies {
        match copy.host.logs(&copy.id, since_ms, copy.runs).await {
            Ok(one) => lines.push(one),
            Err(error) => tracing::debug!("the log of {} cannot be read: {error}", copy.id),
        }
    }
    let changed = until_others_run(look.clone(), servers.to_owned(), name.to_owned(), ids(&copies));
    // Without one that runs, it still waits for the next.
    let lines = stream::select_all(lines).chain(stream::pending());
    Ok(lines.take_until(Box::pin(changed)).boxed())
}

fn ids(copies: &[Copy]) -> Vec<String> {
    let mut ids: Vec<_> = copies.iter().filter(|copy| copy.runs).map(|c| c.id.clone()).collect();
    ids.sort();
    ids
}

async fn until_others_run(look: Arc<Look>, servers: String, name: String, before: Vec<String>) {
    loop {
        sleep(LOOK_EVERY).await;
        let now = copies(&look, &servers, &name).await.unwrap_or_default();
        if ids(&now) != before {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use podnest_actions::areas::compose::PartState;

    use super::*;

    #[test]
    fn old_containers_of_a_swarm_are_not_shown() {
        let of = |name: &str, running: bool, exit_code| ContainerState {
            running,
            exit_code,
            labels: [(COMPOSE.to_owned(), name.to_owned())].into(),
            ..ContainerState::default()
        };
        let all = [
            of("web", true, None),
            of("web", false, Some(1)),
            of("web", true, None),
            of("job", false, Some(0)),
            of("job", false, Some(3)),
            of("", true, None),
        ];
        let seen: Vec<_> = newest(all.iter()).into_iter().map(|p| (p.name, p.state)).collect();
        let running = ("web".to_owned(), PartState::Running);
        assert_eq!(seen, [("job".to_owned(), PartState::Finished), running.clone(), running]);
    }
}
