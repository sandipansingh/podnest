//! Builds images on another server than the one an app runs on.
//!
//! The builder there is the same as here, in a container that Podnest leads through SSH. The source
//! code goes there, and the finished image comes back through `engine` and goes to the app's server
//! while it is written, so it is kept nowhere in between.
//!
//! A server can belong to a team, which can make its Docker answer with anything. So `buildkit`
//! gives an image from there only the name that was asked for.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        deploys::{RUNNING, deploy_group},
        servers::{BUILD, ONLINE, RUN, has_role},
        services::Found,
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, jobs, servers},
    kinds::{JobKind, JobState, ServerKind},
    queue::{self, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, QueryOrder,
    },
};
use serde_json::json;
use tokio::{sync::OnceCell, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    Engine,
    build::{BuildRequest, Builder, Built, CONTAINER},
    deploy::{half_of_memory, log, until},
    host::Host,
    servers::{
        SshHost,
        processor::{chip, differ},
    },
    work::Every,
};

/// In the payload of a deploy's job: the build server that has a place for it.
pub(crate) const ON: &str = "build_on";
/// A build that never ends must not keep its place, because all others on that server wait for it. A
/// server can have another limit in its settings.
const LONGEST_BUILD: Duration = Duration::from_secs(60 * 60);
/// A server that needs longer than this to say something counts as lost.
const ANSWER: Duration = Duration::from_secs(45);

inventory::submit! {
    Every { name: "build_servers", seconds: 60, run: |engine| Box::pin(async move { tidy(&engine).await }) }
}

/// What a connection to a server remembers about the builds there. It is empty until the first one.
#[derive(Default)]
pub(crate) struct Builds {
    builder: OnceCell<Builder>,
    /// Whether a builder that an earlier `engine` left running was stopped.
    tidied: AtomicBool,
}

/// Whose turn it is to build.
#[derive(Clone, Copy)]
pub(crate) enum Turn<'a> {
    /// The job of a deploy. If it has a place on a build server, this is the server.
    Job(Option<&'a str>),
    /// Somebody waits for it, and no job knows the version.
    Now,
}

/// Where a version is built.
pub(crate) enum Place {
    /// On Podnest's own server.
    Here,
    There(Box<servers::Model>, Arc<SshHost>),
}

/// Finds the place to build a version for `host`, the server of the app. `elsewhere` means that the
/// app asks for a build server. Without it, Podnest's own server builds, unless its role says no or
/// it has another kind of processor than the app's server.
///
/// `None` means that another job goes on with the deploy. It waits in the queue of the build server,
/// so that one that is busy or lost holds up nobody else.
pub(crate) async fn place(
    engine: &Engine,
    found: &Found,
    deploy: &deploys::Model,
    elsewhere: bool,
    host: &dyn Host,
    turn: Turn<'_>,
    log: &log::Writer,
) -> Result<Option<Place>> {
    let mut other_chip = None;
    if !elsewhere && builds_here(engine).await? {
        if found.service.server_id != LOCAL_SERVER {
            other_chip = differ(&*engine.host(LOCAL_SERVER).await?, host).await?;
        }
        if other_chip.is_none() {
            return Ok(Some(Place::Here));
        }
    }
    let fitting = find(engine, found, elsewhere, host).await;
    let mut fitting = fitting.map_err(|error| match (&other_chip, error) {
        (Some((here, there)), Error::Conflict { .. }) => Error::conflict(format!(
            "Podnest's own server has {}, and the app's server has {}, so what is built here would \
             not start there. Let a server with {} build apps in its settings, or let GitHub build \
             this app.",
            chip(here),
            chip(there),
            chip(there)
        )),
        (_, error) => error,
    })?;
    let has_turn = |id: &str| match turn {
        // The job of the app's own server has its place already.
        Turn::Job(on) => id == on.unwrap_or(&found.service.server_id),
        Turn::Now => true,
    };
    if let Some(mine) = fitting.iter().position(|(row, _)| has_turn(&row.id))
        && (mine == 0 || matches!(turn, Turn::Job(Some(_))))
    {
        let (row, ssh) = fitting.swap_remove(mine);
        return Ok(Some(Place::There(Box::new(row), ssh)));
    }
    let (row, _) = fitting.swap_remove(0);
    log.say(&format!("{} will build this version as soon as it has a free place", row.name)).await;
    hand_over(engine, found, deploy, &row.id).await?;
    Ok(None)
}

/// Lets a job on the build server go on with the deploy, after this one has ended.
async fn hand_over(
    engine: &Engine,
    found: &Found,
    deploy: &deploys::Model,
    server_id: &str,
) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let still = deploys::Entity::find_by_id(&deploy.id).one(&*tx).await?;
    let Some(still) = still.filter(|row| RUNNING.contains(&row.state)) else { return Ok(()) };
    // The job that builds counts as the first try.
    let tries = (still.tries - 1).max(0);
    let mut change = still.into_active_model();
    change.tries = Set(tries);
    change.update(&*tx).await?;
    let job = NewJob {
        kind: JobKind::Deploy,
        payload: json!({ "handler": "deploy", "deploy_id": deploy.id, ON: server_id }),
        server_id: server_id.to_owned(),
        group_key: Some(deploy_group(&found.service.id)),
        run_at_ms: engine.cx.clock.now_ms(),
    };
    queue::enqueue(&tx, job).await?;
    tx.commit().await
}

impl Place {
    /// Builds an image and loads it into `host`.
    pub(crate) async fn build(
        &self,
        engine: &Engine,
        host: &dyn Host,
        mut request: BuildRequest,
        log: &log::Writer,
        stop: &CancellationToken,
    ) -> Result<Built> {
        let here;
        let row = match self {
            Self::There(row, _) => Some(&**row),
            Self::Here => {
                let db = engine.cx.db.read();
                here = servers::Entity::find_by_id(LOCAL_SERVER).one(db).await?;
                here.as_ref()
            }
        };
        let own = |limit: Option<i64>| limit.and_then(|limit| u64::try_from(limit).ok());
        let longest = own(row.and_then(|row| row.build_minutes));
        let longest = longest.map_or(LONGEST_BUILD, |minutes| Duration::from_secs(minutes * 60));
        let own_memory = own(row.and_then(|row| row.build_memory_mb));
        let Self::There(server, ssh) = self else {
            request.memory_mb = own_memory.unwrap_or(request.memory_mb);
            // Dropping the build ends it, also inside BuildKit.
            let work = engine.builder.build(host, &request, log.sender(), stop.clone());
            return timeout(longest, work).await.unwrap_or_else(|_| {
                Err(Error::conflict(format!("The build was {}", too_long(longest))))
            });
        };
        let name = &server.name;
        log.say(&format!("{name} builds this version")).await;
        let work = async {
            let ready = async {
                let disk = ssh.disk().await?;
                disk.check_room_for_build().map_err(|error| on(name, error))?;
                request.memory_mb = match own_memory {
                    Some(memory) => memory,
                    None => half_of_memory(ssh.server_usage().await?.memory_total_bytes >> 20),
                };
                builder(engine, &server.id, ssh).await
            };
            let builder = until(stop, ready).await?;
            builder.build(host, &request, log.sender(), stop.clone()).await
        };
        let result = timeout(longest, work).await.unwrap_or_else(|_| {
            Err(Error::conflict(format!("The build on {name} was {}", too_long(longest))))
        });
        match result {
            // A lost connection has many faces, such as "BuildKit stopped". This one says what it is.
            Err(error) if !stop.is_cancelled() && !answers(ssh).await => {
                tracing::warn!(%error, "the build server {name} was lost during a build");
                Err(Error::conflict(format!(
                    "The build server {name} stopped answering, so this version was not built. \
                     Check the server and deploy again, or choose another place to build in the \
                     app's settings."
                )))
            }
            result => result,
        }
    }
}

fn too_long(longest: Duration) -> String {
    let minutes = longest.as_secs() / 60;
    format!(
        "not done after {minutes} minute{}, so it was stopped. Look in the log for the step that hangs. If it \
         only needs more time, set a longer time for a build in the settings of the server.",
        if minutes == 1 { "" } else { "s" }
    )
}

async fn builds_here(engine: &Engine) -> Result<bool> {
    let row = servers::Entity::find_by_id(LOCAL_SERVER).one(engine.cx.db.read()).await?;
    Ok(row.is_none_or(|row| has_role(&row, BUILD)))
}

async fn answers(ssh: &SshHost) -> bool {
    matches!(timeout(ANSWER, ssh.disk()).await, Ok(Ok(_)))
}

fn on(name: &str, error: Error) -> Error {
    match error {
        Error::Conflict { message } => {
            Error::conflict(format!("The build server {name}: {message}"))
        }
        error => error,
    }
}

/// The builder of a server. All builds there share it, as they do here.
async fn builder<'a>(engine: &Engine, id: &str, ssh: &'a SshHost) -> Result<&'a Builder> {
    let make = async || {
        let [_, streams] = ssh.for_sandboxes().await?;
        // One machine can be added twice, so each entry has its own.
        Ok(engine.builder.away(streams, &format!("{CONTAINER}-{id}")))
    };
    ssh.builds.builder.get_or_try_init(make).await
}

/// Deletes what the builds on a server left behind. Podnest's own cache there, nothing else.
pub(crate) async fn clear_cache(engine: &Engine, id: &str) -> Result<()> {
    match engine.servers.ssh(id).await? {
        Some(ssh) => builder(engine, id, &ssh).await?.clear_cache().await,
        None => Ok(()),
    }
}

/// The servers that can build this, the best one first.
async fn find(
    engine: &Engine,
    found: &Found,
    elsewhere: bool,
    host: &dyn Host,
) -> Result<Vec<(servers::Model, Arc<SshHost>)>> {
    let wanted = host.platform().await?;
    let wanted = wanted.ok_or_else(|| {
        Error::conflict("Docker on the app's server does not say which processor it has.")
    })?;
    let app =
        App { team: &found.place.project.team_id, server: &found.service.server_id, elsewhere };
    let db = engine.cx.db.read();
    let rows = servers::Entity::find().order_by_asc(servers::Column::Id);
    let rows = app.choose(rows.all(db).await?)?;
    let (mut fitting, mut others, mut silent) = (vec![], vec![], vec![]);
    for row in rows {
        let look = async {
            let ssh = engine.servers.ssh(&row.id).await?;
            let ssh = ssh.ok_or_else(|| Error::not_found("server"))?;
            let platform = ssh.platform().await?;
            Ok::<_, Error>((ssh, platform))
        };
        match timeout(ANSWER, look).await {
            Ok(Ok((ssh, Some(platform)))) if platform == wanted => {
                let jobs = jobs::Entity::find()
                    .filter(jobs::Column::ServerId.eq(&row.id))
                    .filter(jobs::Column::Kind.eq(JobKind::Deploy))
                    .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
                    .count(db)
                    .await?;
                fitting.push((jobs, row, ssh));
            }
            Ok(Ok((_, platform))) => others.push((row.name, platform.unwrap_or_default())),
            Ok(Err(error)) => {
                tracing::warn!(%error, "the build server {} cannot be used", row.name);
                silent.push(row.name);
            }
            Err(_) => silent.push(row.name),
        }
    }
    if fitting.is_empty() {
        return Err(none_fits(&wanted, &others, &silent));
    }
    // Those that run no apps come first, and then the one with the fewest builds.
    fitting.sort_by_key(|(jobs, row, _)| {
        (row.id == found.service.server_id, has_role(row, RUN), *jobs)
    });
    Ok(fitting.into_iter().map(|(_, row, ssh)| (row, ssh)).collect())
}

/// The app that is built.
struct App<'a> {
    team: &'a str,
    server: &'a str,
    elsewhere: bool,
}

impl App<'_> {
    /// The servers that may build it and answered lately. The error is for the person who deploys.
    fn choose(&self, rows: Vec<servers::Model>) -> Result<Vec<servers::Model>> {
        let may = |row: &servers::Model| {
            row.kind != ServerKind::Local
                && has_role(row, BUILD)
                && row.team_id.as_ref().is_none_or(|team| team == self.team)
                // Building there would keep it busy, which is what the app does not want. If
                // Podnest's own server builds nothing, it may be the only one.
                && !(self.elsewhere && row.id == self.server)
        };
        let rows: Vec<_> = rows.into_iter().filter(may).collect();
        if rows.is_empty() {
            return Err(Error::conflict(if self.elsewhere {
                "There is no build server for this app. Add another server that may build apps, or \
                 choose another place to build in the app's settings."
            } else {
                "Podnest's own server builds no apps, and there is no other build server for this \
                 one. Let a server build apps in its settings."
            }));
        }
        let names = names(rows.iter().map(|row| &*row.name));
        let online: Vec<_> = rows.into_iter().filter(|row| row.status == ONLINE).collect();
        if online.is_empty() {
            return Err(Error::conflict(format!(
                "Podnest cannot reach a build server now. It tried: {names}."
            )));
        }
        Ok(online)
    }
}

fn none_fits(wanted: &str, others: &[(String, String)], silent: &[String]) -> Error {
    if others.is_empty() {
        let names = names(silent.iter().map(|name| &**name));
        return Error::conflict(format!(
            "Podnest cannot reach a build server now. It tried: {names}."
        ));
    }
    let others: Vec<_> =
        others.iter().map(|(name, platform)| format!("{name} has {}", chip(platform))).collect();
    Error::conflict(format!(
        "No build server has the same kind of processor as the app's server, which has {}. {}. An \
         image built there would not start.",
        chip(wanted),
        others.join(", ")
    ))
}

fn names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.collect::<Vec<_>>().join(", ")
}

/// Stops the builders that a crash of `engine` left running on other servers.
async fn tidy(engine: &Engine) -> Result<()> {
    for row in servers::Entity::find().all(engine.cx.db.read()).await? {
        if row.kind == ServerKind::Local || row.status != ONLINE {
            continue;
        }
        let one = async {
            let Some(ssh) = engine.servers.ssh(&row.id).await? else { return Ok(()) };
            if !ssh.builds.tidied.load(Ordering::SeqCst) {
                builder(engine, &row.id, &ssh).await?.stop_leftovers().await?;
                ssh.builds.tidied.store(true, Ordering::SeqCst);
            }
            Ok::<_, Error>(())
        };
        if let Ok(Err(error)) = timeout(ANSWER, one).await {
            tracing::warn!(%error, "the builder on {} could not be looked at", row.name);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use podnest_db::values::Json;
    use serde_json::json;

    use super::*;

    fn server(id: &str, team: Option<&str>, roles: &[&str], status: &str) -> servers::Model {
        servers::Model {
            id: id.into(),
            team_id: team.map(Into::into),
            name: id.to_uppercase(),
            kind: ServerKind::Ssh,
            host: None,
            port: None,
            username: None,
            key_sealed: None,
            roles: Json(json!(roles)),
            builds_at_once: 1,
            build_memory_mb: None,
            build_minutes: None,
            status: status.into(),
            last_seen_at: None,
            via_id: None,
        }
    }

    fn choose(elsewhere: bool, rows: Vec<servers::Model>) -> Result<Vec<String>, String> {
        let app = App { team: "mine", server: "app", elsewhere };
        let rows = app.choose(rows).map_err(|error| error.to_string())?;
        Ok(rows.into_iter().map(|row| row.id).collect())
    }

    #[test]
    fn only_a_build_server_of_this_team_builds() {
        let both = [RUN, BUILD];
        let rows = vec![
            servers::Model { kind: ServerKind::Local, ..server(LOCAL_SERVER, None, &both, ONLINE) },
            server("all", None, &[BUILD], ONLINE),
            server("own", Some("mine"), &both, ONLINE),
            server("foreign", Some("other"), &both, ONLINE),
            server("runs", None, &[RUN], ONLINE),
            server("lost", None, &both, "offline"),
            server("app", None, &both, ONLINE),
        ];
        assert_eq!(choose(true, rows.clone()).unwrap(), ["all", "own"]);
        assert_eq!(choose(false, rows).unwrap(), ["all", "own", "app"]);
    }

    #[test]
    fn it_says_why_there_is_none() {
        let app = || server("app", None, &[BUILD], ONLINE);
        assert!(choose(true, vec![app()]).unwrap_err().contains("no build server for this app"));
        assert!(choose(false, vec![]).unwrap_err().contains("own server builds no apps"));
        let lost = vec![app(), server("lost", None, &[BUILD], "offline")];
        assert!(
            choose(true, lost)
                .unwrap_err()
                .contains("cannot reach a build server now. It tried: LOST")
        );
    }

    #[test]
    fn another_processor_is_named() {
        let others = [("Big".to_owned(), "linux/arm64".to_owned())];
        let error = none_fits("linux/amd64", &others, &[]).to_string();
        assert!(error.contains("has Intel or AMD (amd64). Big has ARM (arm64)."), "{error}");
        let error = none_fits("linux/amd64", &[], &["Far".into()]).to_string();
        assert!(error.contains("cannot reach") && error.contains("Far"), "{error}");
    }
}
