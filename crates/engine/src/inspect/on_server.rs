//! A terminal on a server itself: over SSH, and on Podnest's own server through the one shared way
//! in, `Host::make_on_server`. The frames are the same as for a container.

use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};

use anyhow::bail;
use axum::{
    extract::{Path, Query, Request, State},
    response::Response,
};
use bollard::{
    Docker,
    errors::Error as DockerError,
    query_parameters::{ListContainersOptionsBuilder, RemoveContainerOptionsBuilder},
};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use podnest_actions::areas::inspect::on_server;
use podnest_core::{Error, OrInternal, Result};
use russh::{Channel, ChannelMsg, client::Msg};
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, split},
    sync::{Mutex, oneshot},
    time::{sleep, timeout},
};

use super::{
    Inspect, Refusal, is_missing, raw,
    terminal::{self, INPUT, NOT_READ_FOR, SIZE, Window, next_frame, opened, take_upgrade},
};
use crate::{
    host::{Host, LocalHost, Task},
    servers,
};

/// The usual shell of root. The settings of the small container around it mean nothing here.
/// `script` gives it a terminal that the server itself knows, which programs such as tmux need.
/// The zero byte comes first and tells that the way to the server is open. See `is_there`.
const OWN_SHELL: &str = r#"
printf '\0'
unset HOSTNAME
export HOME=/root USER=root LOGNAME=root TERM=xterm-256color
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
cd
SHELL=$(sed -n 's/^root:.*://p' /etc/passwd)
[ -x "$SHELL" ] || SHELL=/bin/sh
export SHELL
command -v script >/dev/null 2>&1 && exec script -q -c "exec $SHELL -l" /dev/null
exec "$SHELL" -l"#;

/// The longest that a terminal stays open. On Podnest's own server its container has the same limit.
const LONGEST: Duration = Duration::from_secs(8 * 60 * 60);
const CHECK_EVERY: Duration = Duration::from_secs(15);
const STARTS_WITHIN: Duration = Duration::from_secs(30);
const LOOK_FOR_LOST_EVERY: Duration = Duration::from_secs(60);

/// An open shell on a server.
pub enum ServerShell {
    OverSsh(servers::Shell),
    Own(OwnShell),
}

/// On the server Podnest runs on, in a container that lives as long as it.
pub struct OwnShell {
    docker: Docker,
    container: String,
    stream: Upgraded,
}

impl OwnShell {
    pub(crate) async fn open(host: &LocalHost, size: (u16, u16)) -> Result<Self> {
        let inside = host.inside().await?;
        let docker = inside.docker;
        let command = ["sh", "-c", OWN_SHELL].map(String::from);
        let container = {
            // `end_lost_shells` waits meanwhile, and so never sees one that is not in the list yet.
            let mut open = OPEN.lock().await;
            let container = host.make_on_server(Task::Terminal, &command).await?;
            open.insert(container.clone());
            container
        };
        let started = async {
            // Before the start, so that nothing is lost.
            let mut stream = raw::attach(&inside.socket, &container).await?;
            docker.start_container(&container, None).await.internal()?;
            is_there(TokioIo::new(&mut stream)).await?;
            Ok(stream)
        };
        match started.await {
            Ok(stream) => {
                Window::Container(&docker, &container).resize(size).await;
                Ok(Self { docker, container, stream })
            }
            Err(error) => {
                remove(&docker, &container).await;
                Err(error)
            }
        }
    }
}

/// Waits until the shell starts on the server. Some machines keep every container away from the
/// server itself, also one with all rights, and then what comes first is the reason.
async fn is_there(mut stream: impl AsyncRead + Unpin) -> Result<()> {
    let mut said = vec![0];
    let read = async {
        let started = stream.read(&mut said).await? == 1 && said[0] == 0;
        if !started {
            (&mut stream).take(1000).read_to_end(&mut said).await?;
        }
        std::io::Result::Ok(started)
    };
    let there = matches!(timeout(STARTS_WITHIN, read).await, Ok(Ok(true)));
    if there {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&said);
    let said = said.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    let reason = if said.is_empty() { "nothing" } else { said };
    Err(Error::conflict(format!(
        "Podnest cannot get from its container to this server, so it cannot open a terminal here. \
         Some cloud machines do not allow that. Use SSH instead. The server said: {reason}"
    )))
}

/// The containers with a shell on Podnest's own server that belong to this process.
static OPEN: Mutex<BTreeSet<String>> = Mutex::const_new(BTreeSet::new());

/// Ends everything that was started in it. It is gone already if the shell ended by itself.
async fn remove(docker: &Docker, container: &str) {
    let options = RemoveContainerOptionsBuilder::default().force(true).build();
    match docker.remove_container(container, Some(options)).await {
        Ok(()) => {}
        Err(error) if is_missing(&error) => {}
        // Docker removes it by itself when the shell has ended.
        Err(DockerError::DockerResponseServerError { status_code: 409, .. }) => {}
        Err(error) => tracing::warn!("a shell on Podnest's own server did not end: {error}"),
    }
    // If that failed, `end_lost_shells` tries again.
    OPEN.lock().await.remove(container);
}

/// Ends the shells on Podnest's own server that nobody is connected to: right away those of an
/// engine that crashed, and later any that could not be ended. Never returns.
pub async fn end_lost_shells(host: &dyn Host) {
    loop {
        if let Err(error) = end_lost(host).await {
            tracing::debug!("could not look for lost shells: {error}");
        }
        sleep(LOOK_FOR_LOST_EVERY).await;
    }
}

async fn end_lost(host: &dyn Host) -> Result<()> {
    let docker = host.inside().await?.docker;
    let open = OPEN.lock().await;
    // Not those of `Task::Job`, which go on without engine on purpose.
    let label = format!("dev.podnest.task={}", Task::Terminal.name());
    let filters = HashMap::from([("label", vec![label])]);
    let options = ListContainersOptionsBuilder::default().all(true).filters(&filters).build();
    let found = docker.list_containers(Some(options)).await.internal()?;
    let names = found.into_iter().flat_map(|it| it.names.unwrap_or_default());
    let names = names.map(|name| name.trim_start_matches('/').to_owned());
    let lost: Vec<_> = names.filter(|name| !open.contains(name)).collect();
    drop(open);
    for name in lost {
        tracing::warn!("ends a shell on Podnest's own server that nobody is connected to");
        remove(&docker, &name).await;
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Wanted {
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
    let permits = inspect.terminals.take(&server)?;
    allowed(&inspect, &server).await?;
    let host = inspect.servers.host(&server).await?;
    let (tell, told) = oneshot::channel();
    // `web` can leave at any time, and then this function just stops. So the shell is made in there,
    // where it also ends.
    inspect.open.clone().spawn(async move {
        let _permits = permits;
        let shell = match host.shell((wanted.columns, wanted.rows)).await {
            Ok(shell) => shell,
            Err(error) => return drop(tell.send(Err(error))),
        };
        // If nobody waits for the answer, the upgrade fails and the shell ends at once.
        tell.send(Ok(())).ok();
        let over = async {
            tokio::select! {
                () = inspect.stop.cancelled() => {}
                () = sleep(LONGEST) => {}
                () = switched_off(&inspect, &server) => {}
            }
        };
        let ended = |result: anyhow::Result<()>| {
            if let Err(error) = result {
                tracing::debug!("a terminal on a server ended: {error}");
            }
        };
        match shell {
            ServerShell::OverSsh(mut shell) => {
                let carried = async { carry_over_ssh(&mut shell.channel, upgrade.await?).await };
                tokio::select! {
                    () = over => {}
                    result = carried => ended(result),
                }
                // The server then ends the shell and what runs in it, but not what somebody started
                // to go on without it, such as with nohup or tmux.
                shell.end().await;
            }
            ServerShell::Own(OwnShell { docker, container, stream }) => {
                let carried = async {
                    let window = Window::Container(&docker, &container);
                    Ok(terminal::carry(stream, upgrade.await?, window).await?)
                };
                tokio::select! {
                    () = over => {}
                    result = carried => ended(result),
                }
                remove(&docker, &container).await;
            }
        }
    });
    told.await.internal()??;
    Ok(opened())
}

/// `web` has checked this too. But it faces the internet, so its word alone opens no shell.
async fn allowed(inspect: &Inspect, server: &str) -> Result<()> {
    let db = inspect.database.get();
    let db = db.ok_or_else(|| Error::conflict("Podnest still starts. Try again in a moment."))?;
    on_server::check(db.read(), server).await?;
    Ok(())
}

async fn switched_off(inspect: &Inspect, server: &str) {
    loop {
        sleep(CHECK_EVERY).await;
        if allowed(inspect, server).await.is_err() {
            return;
        }
    }
}

/// Until the shell ends or the person leaves.
async fn carry_over_ssh(channel: &mut Channel<Msg>, person: Upgraded) -> anyhow::Result<()> {
    let (mut from_person, mut to_person) = split(TokioIo::new(person));
    let mut to_shell = channel.make_writer();
    let (resize, mut sizes) = tokio::sync::mpsc::channel(4);
    let up = async {
        while let Some((kind, bytes)) = next_frame(&mut from_person).await? {
            match (kind, &*bytes) {
                (INPUT, bytes) => timeout(NOT_READ_FOR, to_shell.write_all(bytes)).await??,
                (SIZE, &[a, b, c, d]) => {
                    let size = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
                    resize.send(size).await?;
                }
                _ => bail!("an unknown frame"),
            }
        }
        anyhow::Ok(())
    };
    let down = async {
        loop {
            tokio::select! {
                Some((columns, rows)) = sizes.recv() => {
                    channel.window_change(columns.into(), rows.into(), 0, 0).await?;
                }
                message = channel.wait() => match message {
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                        to_person.write_all(&data).await?;
                    }
                    Some(ChannelMsg::Eof | ChannelMsg::Close) | None => return anyhow::Ok(()),
                    Some(_) => {}
                },
            }
        }
    };
    tokio::select! {
        result = up => result?,
        result = down => result?,
    }
    Ok(to_person.shutdown().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_shell_that_ends_without_a_word_is_not_there() {
        assert!(is_there(&b"\0/ # "[..]).await.is_ok());
        let silent = is_there(&b""[..]).await.unwrap_err();
        assert!(silent.to_string().contains("The server said: nothing"), "{silent}");
        let refused = is_there(&b"nsenter: no"[..]).await.unwrap_err();
        assert!(refused.to_string().contains("The server said: nsenter: no"), "{refused}");
    }
}
