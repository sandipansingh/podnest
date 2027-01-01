//! Tells `web` what the copies of a project do on all of its servers, and gives their logs as one.
//! `web` decides who may ask, and knows the servers from the database.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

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
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::SWARM;
use crate::{
    compose::{COMPOSE, MADE_FROM, part_state},
    deploy::SERVICE,
    host::{
        ContainerState, Host,
        logs::{Room, drop_oldest, many_newest_lines},
    },
    monitoring::Hosts,
    start::{refusal, to_json},
};

/// How soon the log of a new copy is read too.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// A server that is away must not hold up the others.
const LONGEST_LOOK: Duration = Duration::from_secs(10);
/// Of those that ended, only the newest are worth reading.
const MOST_READ: usize = 20;
/// For the old lines of all copies. Together with `LONGEST_LOOK` it is less than `web` waits.
const LONGEST_READ: Duration = Duration::from_secs(7);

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
    let mut all: Vec<_> = everywhere(look, servers).await.into_iter().filter_map(|a| a.1).collect();
    for (_, states) in &mut all {
        states.retain(|state| label(state, SWARM) == Some(name));
    }
    let versions = versions(all.iter().flat_map(|(_, states)| states));
    let mut copies = Vec::new();
    for (host, states) in &all {
        let own = states.iter().filter(|state| versions.contains(&label(state, MADE_FROM)));
        let own = own.take(MOST_READ);
        copies.extend(own.map(|state| Copy {
            host: host.clone(),
            id: state.id.clone(),
            runs: state.running,
        }));
    }
    if copies.is_empty() { Err(Error::not_found("container")) } else { Ok(copies) }
}

/// The versions that run, or else the newest. A Swarm keeps containers of older ones that ended, and
/// `web` only knows what to hide in the lines of the versions that can run now.
fn versions<'a>(all: impl Iterator<Item = &'a ContainerState>) -> BTreeSet<Option<&'a str>> {
    let all: Vec<_> = all.collect();
    let runs = all.iter().filter(|state| state.running || state.restarting);
    let runs: BTreeSet<_> = runs.map(|state| label(state, MADE_FROM)).collect();
    if !runs.is_empty() {
        return runs;
    }
    let newest = all.iter().max_by_key(|state| state.made_ms);
    newest.map(|state| label(state, MADE_FROM)).into_iter().collect()
}

type Lines = BoxStream<'static, Result<LogLine>>;

/// The newest lines of all copies, by their time.
async fn last_lines(look: &Look, servers: &str, name: &str, last: u32) -> Result<Lines> {
    let copies = copies(look, servers, name).await?;
    let (until, room) = (Instant::now() + LONGEST_READ, Room::new(copies.len()));
    let read = copies
        .iter()
        .map(|copy| many_newest_lines(&*copy.host, &copy.id, last as usize, until, &room));
    let mut all: Vec<_> = join_all(read).await.into_iter().flatten().collect();
    all.sort_by_key(|line| line.at_ms);
    drop_oldest(&mut all, last as usize);
    Ok(stream::iter(all.into_iter().map(Ok)).boxed())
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
    use async_trait::async_trait;
    use futures_util::TryStreamExt;
    use podnest_actions::areas::compose::PartState;
    use podnest_core::ContainerSpec;

    use super::*;
    use crate::host::{BoxRead, ContainerUsage, DiskSpace, ExecOutput, ServerUsage};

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

    #[test]
    fn only_versions_that_can_run_now_are_read() {
        let of = |version: &str, running: bool, made_ms| ContainerState {
            running,
            made_ms,
            labels: [(MADE_FROM.to_owned(), version.to_owned())].into(),
            ..ContainerState::default()
        };
        let read = |all: &[ContainerState]| -> Vec<String> {
            versions(all.iter()).into_iter().flatten().map(str::to_owned).collect()
        };
        // While a new version comes, both run.
        assert_eq!(read(&[of("c", true, 3), of("a", false, 1), of("b", true, 2)]), ["b", "c"]);
        // All have ended. The server with the older ones can come last.
        assert_eq!(read(&[of("b", false, 3), of("b", false, 2), of("a", false, 1)]), ["b"]);
        assert_eq!(read(&[of("a", false, 1), of("b", false, 2)]), ["b"]);
        assert!(read(&[]).is_empty());
    }

    /// Copies with 45,000 lines, one for each millisecond. Those that are slow send 2,000 a second.
    struct Copies(Vec<(&'static str, &'static str)>);

    #[async_trait]
    impl Host for Copies {
        async fn list(&self) -> Result<Vec<ContainerState>> {
            let state = |(name, version): &(&str, &str)| ContainerState {
                id: (*name).to_owned(),
                running: *version == "new",
                labels: [
                    (SWARM.to_owned(), "svc-web".to_owned()),
                    (MADE_FROM.to_owned(), (*version).to_owned()),
                ]
                .into(),
                ..ContainerState::default()
            };
            Ok(self.0.iter().map(state).collect())
        }
        async fn last_logs(&self, id: &str, lines: u32) -> Result<Lines> {
            let (id, slow) = (id.to_owned(), id.starts_with("slow"));
            let lines = stream::iter(45_000 - i64::from(lines)..45_000).then(move |at_ms| {
                let source = id.clone();
                async move {
                    if slow && at_ms % 100 == 0 {
                        sleep(Duration::from_millis(50)).await;
                    }
                    let (stream, text) = (podnest_core::Stream::Out, String::new());
                    Ok(LogLine { at_ms, source, stream, text })
                }
            });
            Ok(lines.boxed())
        }
        async fn pull_image(&self, _: &str) -> Result<()> {
            unimplemented!()
        }
        async fn start(&self, _: &ContainerSpec) -> Result<String> {
            unimplemented!()
        }
        async fn ensure_network(&self, _: &str, _: &str) -> Result<()> {
            unimplemented!()
        }
        async fn stop(&self, _: &str, _: Duration) -> Result<()> {
            unimplemented!()
        }
        async fn remove(&self, _: &str) -> Result<()> {
            unimplemented!()
        }
        async fn state(&self, _: &str) -> Result<Option<ContainerState>> {
            unimplemented!()
        }
        async fn logs(&self, _: &str, _: i64, _: bool) -> Result<Lines> {
            unimplemented!()
        }
        async fn exec(&self, _: &str, _: &[String]) -> Result<ExecOutput> {
            unimplemented!()
        }
        async fn exec_stream(&self, _: &str, _: &[String], _: Option<BoxRead>) -> Result<BoxRead> {
            unimplemented!()
        }
        async fn load_image(&self, _: BoxRead) -> Result<String> {
            unimplemented!()
        }
        async fn remove_image(&self, _: &str) -> Result<()> {
            unimplemented!()
        }
        async fn remove_volume(&self, _: &str) -> Result<()> {
            unimplemented!()
        }
        async fn usage(&self) -> Result<Vec<ContainerUsage>> {
            unimplemented!()
        }
        async fn server_usage(&self) -> Result<ServerUsage> {
            unimplemented!()
        }
        async fn disk(&self) -> Result<DiskSpace> {
            unimplemented!()
        }
    }

    struct One(Arc<Copies>);

    #[async_trait]
    impl Hosts for One {
        async fn host(&self, _: &str) -> Result<Arc<dyn Host>> {
            Ok(self.0.clone())
        }
    }

    /// By the copy: how many lines, and the time of the newest.
    async fn read(copies: &[(&'static str, &'static str)], last: u32) -> Vec<(usize, i64)> {
        let servers = Arc::new(One(Arc::new(Copies(copies.to_vec()))));
        let look = Look { servers, stop: CancellationToken::new() };
        let begin = Instant::now();
        let lines = last_lines(&look, "srv_a", "svc-web", last).await.unwrap();
        let lines: Vec<_> = lines.try_collect().await.unwrap();
        assert!(begin.elapsed() < Duration::from_secs(9), "{:?}", begin.elapsed());
        assert!(lines.is_sorted_by_key(|line| line.at_ms));
        let of = |(name, _): &(&str, &str)| {
            let own = lines.iter().filter(|line| line.source == *name);
            (own.clone().count(), own.map(|line| line.at_ms).max().unwrap_or_default())
        };
        copies.iter().map(of).collect()
    }

    #[tokio::test]
    async fn a_slow_server_gives_fewer_old_lines_and_all_new_ones() {
        let newest = 44_999;
        let one = [("slow", "new"), ("quick", "new"), ("ended", "old")];
        assert_eq!(read(&one, 1000).await, [(500, newest), (500, newest), (0, 0)]);
        // It has time for 10,000. They take the place of as many older ones.
        assert_eq!(read(&one, 40_000).await, [(10_000, newest), (30_000, newest), (0, 0)]);
        let many = ["slow1", "slow2", "slow3", "slow4", "slow5"].map(|name| (name, "new"));
        assert_eq!(read(&many, 40_000).await, [(8000, newest); 5]);
    }
}
