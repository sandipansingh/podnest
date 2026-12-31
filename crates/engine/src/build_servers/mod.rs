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
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        servers::{BUILD, ONLINE, RUN, has_role},
        services::Found,
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::servers,
    kinds::ServerKind,
    sea_orm::{EntityTrait, QueryOrder},
};
use tokio::{sync::OnceCell, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    Engine,
    build::{BuildRequest, Builder, Built, CONTAINER},
    deploy::{half_of_memory, log, until},
    host::Host,
    servers::SshHost,
    work::Every,
};

/// How often a build that waits looks for a free place.
const LOOK_AGAIN: Duration = Duration::from_secs(3);
/// A server that needs longer than this to say something counts as lost.
const ANSWER: Duration = Duration::from_secs(45);

inventory::submit! {
    Every { name: "build_servers", seconds: 60, run: |engine| Box::pin(async move { tidy(&engine).await }) }
}

/// What a connection to a server remembers about the builds there. It is empty until the first one.
#[derive(Default)]
pub(crate) struct Builds {
    builder: OnceCell<Builder>,
    running: Arc<AtomicUsize>,
    /// Whether a builder that an earlier `engine` left running was stopped.
    tidied: AtomicBool,
}

/// The place of one running build.
struct Seat(Arc<AtomicUsize>);

impl Builds {
    fn seat(&self, most: i64) -> Option<Seat> {
        let most = usize::try_from(most).unwrap_or(1).max(1);
        let add = |now: usize| (now < most).then_some(now + 1);
        self.running.try_update(Ordering::SeqCst, Ordering::SeqCst, add).ok()?;
        Some(Seat(self.running.clone()))
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Builds an image and loads it into `host`, the server of the app. `elsewhere` means that the app
/// asks for a build server. Without it, Podnest's own server builds, unless its role says no.
pub(crate) async fn build(
    engine: &Engine,
    found: &Found,
    elsewhere: bool,
    host: &dyn Host,
    mut request: BuildRequest,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<Built> {
    if !elsewhere && builds_here(engine).await? {
        return engine.builder.build(host, &request, log.sender(), stop.clone()).await;
    }
    let find = find(engine, found, elsewhere, host, log);
    let (server, ssh, _seat) = until(stop, find).await?;
    let name = &server.name;
    log.say(&format!("{name} builds this version")).await;
    let ready = async {
        ssh.disk().await?.check_room_for_build().map_err(|error| on(name, error))?;
        request.memory_mb = half_of_memory(ssh.server_usage().await?.memory_total_bytes >> 20);
        builder(engine, &server.id, &ssh).await
    };
    let result = match until(stop, ready).await {
        Ok(builder) => builder.build(host, &request, log.sender(), stop.clone()).await,
        Err(error) => Err(error),
    };
    match result {
        // A lost connection has many faces, such as "BuildKit stopped". This one says what it is.
        Err(error) if !stop.is_cancelled() && !answers(&ssh).await => {
            tracing::warn!(%error, "the build server {name} was lost during a build");
            Err(Error::conflict(format!(
                "The build server {name} stopped answering, so this version was not built. Check \
                 the server and deploy again, or choose another place to build in the app's \
                 settings."
            )))
        }
        result => result,
    }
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

/// Waits for a server that can build this now.
async fn find(
    engine: &Engine,
    found: &Found,
    elsewhere: bool,
    host: &dyn Host,
    log: &log::Writer,
) -> Result<(servers::Model, Arc<SshHost>, Seat)> {
    let wanted = host.platform().await?;
    let wanted = wanted.ok_or_else(|| {
        Error::conflict("Docker on the app's server does not say which processor it has.")
    })?;
    let app =
        App { team: &found.place.project.team_id, server: &found.service.server_id, elsewhere };
    let mut said = false;
    loop {
        let rows = servers::Entity::find().order_by_asc(servers::Column::Id);
        let rows = app.choose(rows.all(engine.cx.db.read()).await?)?;
        let (mut fitting, mut others, mut silent) = (vec![], vec![], vec![]);
        for row in rows {
            let look = async {
                let ssh = engine.servers.ssh(&row.id).await?;
                let ssh = ssh.ok_or_else(|| Error::not_found("server"))?;
                let platform = ssh.platform().await?;
                Ok::<_, Error>((ssh, platform))
            };
            match timeout(ANSWER, look).await {
                Ok(Ok((ssh, Some(platform)))) if platform == wanted => fitting.push((row, ssh)),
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
        fitting.sort_by_key(|(row, ssh)| {
            let running = ssh.builds.running.load(Ordering::SeqCst);
            (row.id == found.service.server_id, has_role(row, RUN), running)
        });
        for (row, ssh) in fitting {
            if let Some(seat) = ssh.builds.seat(row.builds_at_once) {
                return Ok((row, ssh, seat));
            }
        }
        if !said {
            log.say("Every build server is busy, so this build waits for a free place").await;
            said = true;
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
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

fn chip(platform: &str) -> &str {
    match platform {
        "linux/amd64" => "Intel or AMD (amd64)",
        "linux/arm64" => "ARM (arm64)",
        "" => "an unknown one",
        other => other,
    }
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
            status: status.into(),
            last_seen_at: None,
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

    #[test]
    fn a_place_is_free_again_after_the_build() {
        let builds = Builds::default();
        let one = builds.seat(1).unwrap();
        assert!(builds.seat(1).is_none());
        let two = builds.seat(2).unwrap();
        drop(one);
        assert!(builds.seat(1).is_none());
        drop(two);
        assert!(builds.seat(1).is_some());
    }
}
