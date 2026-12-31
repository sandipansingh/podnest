//! A terminal in the container of an app.
//!
//! `web` sends frames: one byte for the kind, four for the length, and then that many bytes. Back
//! come the bytes of the terminal as they are.

use std::time::Duration;

use anyhow::{anyhow, bail};
use axum::{
    extract::{Path, Query, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use bollard::{
    Docker,
    exec::{CreateExecOptions, ResizeExecOptions},
    query_parameters::ResizeContainerTTYOptionsBuilder,
};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use podnest_core::{Error, Result, new_id};
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, copy, split},
    time::timeout,
};

use super::{Inside, Inspect, Refusal, docker_error, is_missing, raw};
use crate::{
    deploy::SERVICE,
    host::{ENVIRONMENT, Host, MANAGED},
};

const LARGEST_FRAME: usize = 64 * 1024;
/// How long a program may leave what was typed. While it waits here, nobody notices that the person
/// has left.
pub(super) const NOT_READ_FOR: Duration = Duration::from_secs(30);
/// How long the container may take to answer. Its `sh` is whatever the app put there.
const ANSWERS_WITHIN: Duration = Duration::from_secs(20);
pub(super) const INPUT: u8 = 0;
pub(super) const SIZE: u8 = 1;

const SHELL: &str = "command -v bash >/dev/null 2>&1 && exec bash || exec sh";
/// Docker leaves a shell running when its terminal is gone. Everything that was started in the
/// terminal has the mark `$1` among its env vars.
///
/// The shell itself, which has no parent in the container, goes last. Until then it takes note of
/// the end of the others. Otherwise the app's first process would have to, and PostgreSQL takes a
/// stranger that was killed for a crash of its own.
const END: &str = r#"
each() {
  for p in /proc/[0-9]*; do
    grep -q "$3" "$p/environ" 2>/dev/null || continue
    if grep -q '^PPid:[[:space:]]*0$' "$p/status" 2>/dev/null; then who=shell; else who=rest; fi
    [ "$who" = "$1" ] && kill -s "$2" "${p#/proc/}" 2>/dev/null
  done
}
each rest HUP "$1"
sleep 1
each rest KILL "$1"
sleep 0.2 2>/dev/null
each shell KILL "$1"
each rest KILL "$1"
exit 0"#;
const MARK: &str = "PODNEST_TERMINAL";

#[derive(Deserialize)]
pub(super) struct Wanted {
    /// Its ID or name.
    container: String,
    service_id: String,
    environment_id: String,
    columns: u16,
    rows: u16,
}

/// With `Upgrade: tcp`. After the answer 101 the terminal is open.
pub async fn open(
    State(inspect): State<Inspect>,
    Path(server): Path<String>,
    Query(wanted): Query<Wanted>,
    mut request: Request,
) -> Result<Response, Refusal> {
    let upgrade = take_upgrade(&mut request)?;
    let permits = inspect.terminals.take(&wanted.service_id)?;
    let host = inspect.servers.host(&server).await?;
    let inside = host.inside().await?;
    let container = find(&inside, &wanted).await?;
    check_shell(&*host, &container).await?;

    let mark = new_id("term");
    let shell = start(&inside, &container, &mark, (wanted.columns, wanted.rows)).await;
    let stop = inspect.stop.clone();
    inspect.open.spawn(async move {
        let _permits = permits;
        let carried = async {
            let (exec, shell) = shell?;
            carry(
                shell,
                upgrade.await.map_err(anyhow::Error::from)?,
                Window::Exec(&inside.docker, &exec),
            )
            .await
        };
        tokio::select! {
            () = stop.cancelled() => {}
            result = carried => if let Err(error) = result {
                tracing::debug!("a terminal ended: {error}");
            }
        }
        let end = ["sh", "-c", END, "end", &mark].map(String::from);
        match timeout(ANSWERS_WITHIN, host.exec(&container, &end)).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::debug!("what ran in a terminal was not ended: {error}"),
            Err(_) => tracing::debug!("what ran in a terminal was not ended in time"),
        }
    });
    Ok(opened())
}

pub(super) fn take_upgrade(request: &mut Request) -> Result<OnUpgrade> {
    let upgrade = request.extensions_mut().remove::<OnUpgrade>();
    upgrade.ok_or_else(|| Error::invalid("", "This address needs the header Upgrade: tcp."))
}

pub(super) fn opened() -> Response {
    let headers = [(header::CONNECTION, "upgrade"), (header::UPGRADE, "tcp")];
    (StatusCode::SWITCHING_PROTOCOLS, headers).into_response()
}

/// The full ID, if the container is really one of this service.
async fn find(inside: &Inside, wanted: &Wanted) -> Result<String> {
    let missing = || Error::not_found("container");
    let found = match inside.docker.inspect_container(&wanted.container, None).await {
        Ok(found) => found,
        Err(error) if is_missing(&error) => return Err(missing()),
        Err(error) => return Err(docker_error(error)),
    };
    let labels = found.config.and_then(|config| config.labels).unwrap_or_default();
    let has = |label: &str, value: &str| labels.get(label).is_some_and(|it| it == value);
    let own = has(MANAGED, "true")
        && has(SERVICE, &wanted.service_id)
        && has(ENVIRONMENT, &wanted.environment_id);
    let id = found.id.filter(|_| own).ok_or_else(missing)?;
    if found.state.and_then(|state| state.running) != Some(true) {
        return Err(Error::conflict("This container is not running."));
    }
    Ok(id)
}

async fn check_shell(host: &dyn Host, container: &str) -> Result<()> {
    let none = "This image has no shell, so it has no terminal.";
    let ask = ["sh", "-c", ":"].map(String::from);
    let slow = |_| Error::conflict("This container does not answer, so it has no terminal.");
    match timeout(ANSWERS_WITHIN, host.exec(container, &ask)).await.map_err(slow)? {
        Ok(output) if output.exit_code == 0 => Ok(()),
        Ok(output) if [126, 127].contains(&output.exit_code) => Err(Error::conflict(none)),
        // Some versions of Docker refuse a missing program right away.
        Err(Error::Invalid { .. }) => Err(Error::conflict(none)),
        Ok(output) => Err(anyhow!("sh ended with {}", output.exit_code).into()),
        Err(error) => Err(error),
    }
}

async fn start(
    inside: &Inside,
    container: &str,
    mark: &str,
    size: (u16, u16),
) -> Result<(String, Upgraded)> {
    let options = CreateExecOptions {
        attach_stdin: Some(true),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        tty: Some(true),
        env: Some(vec![format!("{MARK}={mark}"), "TERM=xterm-256color".to_owned()]),
        cmd: Some(["sh", "-c", SHELL].map(String::from).to_vec()),
        ..Default::default()
    };
    let exec = inside.docker.create_exec(container, options).await.map_err(docker_error)?;
    let shell = raw::start_terminal(&inside.socket, &exec.id, size).await?;
    Ok((exec.id, shell))
}

/// What Docker calls the thing that has the terminal.
pub(super) enum Window<'a> {
    Exec(&'a Docker, &'a str),
    Container(&'a Docker, &'a str),
}

impl Window<'_> {
    /// The shell may just have ended.
    pub async fn resize(&self, (width, height): (u16, u16)) {
        let (w, h) = (width.into(), height.into());
        let done = match self {
            Self::Exec(docker, id) => {
                docker.resize_exec(id, ResizeExecOptions { width, height }).await
            }
            Self::Container(docker, id) => {
                let size = ResizeContainerTTYOptionsBuilder::default().w(w).h(h).build();
                docker.resize_container_tty(id, size).await
            }
        };
        done.ok();
    }
}

/// Until the shell ends or the person leaves.
pub(super) async fn carry(shell: Upgraded, person: Upgraded, window: Window<'_>) -> Result<()> {
    let (mut from_shell, mut to_shell) = split(TokioIo::new(shell));
    let (mut from_person, mut to_person) = split(TokioIo::new(person));
    let up = async {
        while let Some((kind, bytes)) = next_frame(&mut from_person).await? {
            match (kind, &*bytes) {
                (INPUT, bytes) => timeout(NOT_READ_FOR, to_shell.write_all(bytes)).await??,
                (SIZE, &[a, b, c, d]) => {
                    let size = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
                    timeout(Duration::from_secs(10), window.resize(size)).await.ok();
                }
                _ => bail!("an unknown frame"),
            }
        }
        Ok(())
    };
    tokio::select! {
        result = up => result?,
        result = copy(&mut from_shell, &mut to_person) => { result?; }
    }
    Ok(to_person.shutdown().await?)
}

/// `None` when the other side has left.
pub(super) async fn next_frame(
    from: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<Option<(u8, Vec<u8>)>> {
    let Ok(kind) = from.read_u8().await else { return Ok(None) };
    let length = from.read_u32().await? as usize;
    if length > LARGEST_FRAME {
        bail!("a frame of {length} bytes");
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes).await?;
    Ok(Some((kind, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_have_a_limit() {
        let mut two = &[0, 0, 0, 0, 2, b'l', b's', 1, 0, 0, 0, 4, 0, 80, 0, 24][..];
        assert_eq!(next_frame(&mut two).await.unwrap(), Some((INPUT, b"ls".to_vec())));
        assert_eq!(next_frame(&mut two).await.unwrap(), Some((SIZE, vec![0, 80, 0, 24])));
        assert_eq!(next_frame(&mut two).await.unwrap(), None);
        assert!(next_frame(&mut &[0, 255, 0, 0, 0][..]).await.is_err());
        assert!(next_frame(&mut &[0, 0, 0, 0, 9, 1][..]).await.is_err());
    }
}
