use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{self, Poll, ready},
    time::Duration,
};

use anyhow::{Context, anyhow};
use async_trait::async_trait;
use bollard::Docker;
use futures_util::stream::BoxStream;
use podnest_actions::areas::gpu::ServerGpus;
use podnest_core::{Config, ContainerCommand, ContainerSpec, Error, LogLine, Result};
use podnest_integrations::registries;
use tokio::io::{AsyncRead, ReadBuf};

use super::{
    door::Door,
    gate::{self, Gate},
    link::{Link, Login},
    set_up::{Places, set_up},
};
use crate::{
    build_servers::Builds,
    host::{
        Apart, BoxRead, ContainerState, ContainerUsage, DiskSpace, ExecOutput, Folders, Host,
        LocalHost, ServerUsage, SpaceOf, SpaceUsed, Task, of_server, only,
    },
    inspect::{Inside, ServerShell},
    routes::Caddy,
};

const DOCKER: &str = "/var/run/docker.sock";
const TIMEOUT: Duration = Duration::from_secs(60);
/// The folder may be hidden from us, and then the main disk is the best guess.
const DISK: &str = "dir=$(docker info -f '{{.DockerRootDir}}') && [ -n \"$dir\" ] || exit 1
[ -d \"$dir\" ] || dir=/
df -Pk \"$dir\"";

const USAGE: &str = "cat /proc/stat && echo ---- && cat /proc/meminfo";
const BETWEEN: &str = "\n----\n";

/// Docker on another server. It is the same code as for this one, led through SSH.
pub struct SshHost {
    link: Arc<Link>,
    /// For short questions, all on one connection.
    calls: LocalHost,
    /// For what takes long or sends a lot. Each gets its own connection.
    streams: LocalHost,
    caddy: Caddy,
    places: Places,
    config: Config,
    /// Only while an app there has a login gate.
    gate: Mutex<Option<Gate>>,
    pub(crate) builds: Builds,
    _doors: [Door; 3],
}

impl SshHost {
    /// Does not connect yet, so it works while the server is away. Needs a running Tokio.
    pub fn new(login: Login, config: &Config) -> Result<Self> {
        Self::with_places(login, config, Places::default())
    }

    #[doc(hidden)]
    pub fn with_places(login: Login, config: &Config, places: Places) -> Result<Self> {
        let places = places.on(&login.host);
        let link = Arc::new(Link::new(login)?);
        let (calls, streams) =
            (Door::new(link.clone(), DOCKER, false)?, Door::new(link.clone(), DOCKER, true)?);
        let routes = Door::new(link.clone(), &places.caddy_socket(), false)?;
        // Whoever writes in the home of this user can sign in as them, so no app may use it.
        // `LocalHost` keeps apps out of `data_dir`, and SshHost needs it for nothing else.
        let home = PathBuf::from("/home").join(&link.login().user);
        let config = Config { data_dir: home, ..config.clone() };
        let host = |door: &Door| LocalHost::new(door.path().clone(), &config);
        Ok(Self {
            calls: host(&calls),
            streams: host(&streams),
            caddy: Caddy::new(routes.path().clone())
                .with_container(&places.caddy)
                .with_docker(calls.path().clone())
                .with_web(format!("unix/{}/{}", gate::INSIDE, gate::SOCKET)),
            link,
            places,
            config,
            gate: Mutex::default(),
            builds: Builds::default(),
            _doors: [calls, streams, routes],
        })
    }

    pub fn login(&self) -> &Login {
        self.link.login()
    }

    /// The Caddy that receives the visitors of this server.
    pub fn caddy(&self) -> Caddy {
        self.caddy.clone()
    }

    /// Lets this server's Caddy ask `web` about visitors of these apps, and of no others.
    pub fn let_ask(&self, services: HashSet<String>) {
        let mut gate = self.gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if services.is_empty() {
            *gate = None;
        } else if let Some(gate) = &*gate {
            gate.set(services);
        } else {
            let (folder, web) = (self.places.gate.clone(), self.places.web.clone());
            *gate = Some(Gate::open(self.link.clone(), folder, web, services));
        }
    }

    /// Installs Docker if it is missing, and starts Caddy. The error is for the person who added
    /// the server. `image` is the Caddy it gets, if not the one of this version of Podnest.
    pub async fn set_up(&self, image: Option<&str>) -> Result<()> {
        set_up(&self.link, &self.places, image).await
    }

    /// Runs a fixed script on the server as the administrator. Values that change go through
    /// `input`, or through `quote`. It may stop halfway when the connection is lost.
    pub(crate) async fn run_as_admin(
        &self,
        command: &str,
        input: &[u8],
        limit: Duration,
    ) -> Result<ExecOutput> {
        self.link.run(command, input, limit).await
    }

    /// A door for one command, which then knows whether its own connection was lost.
    fn own_door(&self) -> Result<(Door, LocalHost)> {
        let door = Door::new(self.link.clone(), DOCKER, true)?;
        let host = LocalHost::new(door.path().clone(), &self.config);
        Ok((door, host))
    }

    /// First makes sure that the server answers, because that error explains more.
    async fn there<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.link.reach().await?;
        work.await.map_err(|error| match error {
            Error::Internal(cause) => {
                Error::Internal(cause.context(format!("server {}", self.link.login().host)))
            }
            error => error,
        })
    }
}

/// What a command writes. Docker sends it without a length, so a lost connection looks like the end,
/// and the command itself may have ended well. Half a dump must not pass for a whole one.
struct Whole {
    output: BoxRead,
    door: Door,
}

impl AsyncRead for Whole {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let (before, room) = (buffer.filled().len(), buffer.remaining() > 0);
        let read = ready!(self.output.as_mut().poll_read(cx, buffer));
        let ended = read.is_err() || room && buffer.filled().len() == before;
        Poll::Ready(if ended && self.door.broken() { Err(broke_off()) } else { read })
    }
}

fn broke_off() -> io::Error {
    io::Error::other("the SSH connection broke off before the command was done")
}

#[async_trait]
impl Host for SshHost {
    async fn ensure_network(&self, environment_id: &str, subnet: &str) -> Result<()> {
        self.there(self.calls.ensure_network(environment_id, subnet)).await
    }

    async fn start(&self, spec: &ContainerSpec) -> Result<String> {
        self.there(self.calls.start(spec)).await
    }

    async fn stop(&self, id: &str, grace: Duration) -> Result<()> {
        self.there(self.calls.stop(id, grace)).await
    }

    async fn restart(&self, id: &str, grace: Duration) -> Result<()> {
        self.there(self.calls.restart(id, grace)).await
    }

    async fn rename(&self, id: &str, name: &str) -> Result<()> {
        self.there(self.calls.rename(id, name)).await
    }

    async fn remove(&self, id: &str) -> Result<()> {
        self.there(self.calls.remove(id)).await
    }

    async fn state(&self, id: &str) -> Result<Option<ContainerState>> {
        self.there(self.calls.state(id)).await
    }

    async fn folders(&self, id: &str, env: &[&str]) -> Result<Option<Folders>> {
        self.there(self.calls.folders(id, env)).await
    }

    async fn image_folders(&self, image: &str, env: &[&str]) -> Result<Folders> {
        self.there(self.calls.image_folders(image, env)).await
    }

    async fn list(&self) -> Result<Vec<ContainerState>> {
        self.there(self.calls.list()).await
    }

    async fn logs(
        &self,
        id: &str,
        since_ms: i64,
        follow: bool,
    ) -> Result<BoxStream<'static, Result<LogLine>>> {
        self.there(self.streams.logs(id, since_ms, follow)).await
    }

    async fn last_logs(&self, id: &str, lines: u32) -> Result<BoxStream<'static, Result<LogLine>>> {
        self.there(self.streams.last_logs(id, lines)).await
    }

    async fn exec(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        self.exec_with(id, &ContainerCommand::new(command)).await
    }

    async fn exec_with(&self, id: &str, command: &ContainerCommand) -> Result<ExecOutput> {
        let (door, host) = self.own_door()?;
        let output = self.there(host.exec_with(id, command)).await;
        if door.broken() { Err(broke_off().into()) } else { output }
    }

    async fn run_beside(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        let (door, host) = self.own_door()?;
        let output = self.there(host.run_beside(id, command)).await;
        if door.broken() { Err(broke_off().into()) } else { output }
    }

    async fn run_beside_with_https(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        let (door, host) = self.own_door()?;
        let output = self.there(host.run_beside_with_https(id, command)).await;
        if door.broken() { Err(broke_off().into()) } else { output }
    }

    async fn run_apart(&self, apart: &Apart) -> Result<ExecOutput> {
        let (door, host) = self.own_door()?;
        let output = self.there(host.run_apart(apart)).await;
        if door.broken() { Err(broke_off().into()) } else { output }
    }

    async fn space(&self, of: SpaceOf<'_>) -> Result<SpaceUsed> {
        let (door, host) = self.own_door()?;
        let used = self.there(host.space(of)).await;
        if door.broken() { Err(broke_off().into()) } else { used }
    }

    async fn exec_stream(
        &self,
        id: &str,
        command: &[String],
        input: Option<BoxRead>,
    ) -> Result<BoxRead> {
        self.exec_stream_with(id, &ContainerCommand::new(command), input).await
    }

    async fn exec_stream_with(
        &self,
        id: &str,
        command: &ContainerCommand,
        input: Option<BoxRead>,
    ) -> Result<BoxRead> {
        let (door, host) = self.own_door()?;
        let output = self.there(host.exec_stream_with(id, command, input)).await?;
        Ok(Box::pin(Whole { output, door }))
    }

    async fn run_on_server(&self, task: Task, command: &[String]) -> Result<BoxRead> {
        let (door, host) = self.own_door()?;
        let output = self.there(host.run_on_server(task, command)).await?;
        Ok(Box::pin(Whole { output, door }))
    }

    async fn for_sandboxes(&self) -> Result<[Docker; 2]> {
        let [calls, _] = self.there(self.calls.for_sandboxes()).await?;
        let [streams, _] = self.streams.for_sandboxes().await?;
        Ok([calls, streams])
    }

    async fn pull_image(&self, image: &str) -> Result<()> {
        self.there(self.streams.pull_image(image)).await
    }

    async fn take_image(
        &self,
        image: &str,
        login: Option<&registries::Login>,
        name: &str,
    ) -> Result<Option<u16>> {
        self.there(self.streams.take_image(image, login, name)).await
    }

    async fn image_id(&self, name: &str) -> Result<Option<String>> {
        self.there(self.calls.image_id(name)).await
    }

    async fn gpus(&self) -> Result<ServerGpus> {
        self.there(self.streams.gpus()).await
    }

    async fn remove_volume(&self, name: &str) -> Result<()> {
        self.there(self.calls.remove_volume(name)).await
    }

    async fn check_volumes(&self) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
        self.there(self.calls.check_volumes()).await
    }

    async fn volumes(&self, environment_id: &str) -> Result<Vec<String>> {
        self.there(self.calls.volumes(environment_id)).await
    }

    async fn users_of(&self, volume: &str) -> Result<Vec<(String, Option<String>)>> {
        self.there(self.calls.users_of(volume)).await
    }

    async fn images(&self, name: &str) -> Result<Vec<String>> {
        self.there(self.calls.images(name)).await
    }

    async fn remove_network(&self, environment_id: &str, caddy: &str) -> Result<()> {
        self.there(self.calls.remove_network(environment_id, caddy)).await
    }

    async fn usage(&self) -> Result<Vec<ContainerUsage>> {
        self.there(self.calls.usage()).await
    }

    /// Not from `LocalHost`, which reads the files of the server Podnest runs on.
    async fn server_usage(&self) -> Result<ServerUsage> {
        let output = self.link.run(USAGE, b"", TIMEOUT).await?;
        let output = String::from_utf8_lossy(&output.out);
        let read = output.split_once(BETWEEN).and_then(|(stat, memory)| of_server(stat, memory));
        Ok(read.with_context(|| format!("/proc on {} is unknown", self.link.login().host))?)
    }

    async fn inside(&self) -> Result<Inside> {
        let docker = self.there(self.calls.inside()).await?.docker;
        Ok(Inside { docker, ..self.there(self.streams.inside()).await? })
    }

    async fn shell(&self, size: (u16, u16)) -> Result<ServerShell> {
        Ok(ServerShell::OverSsh(self.link.shell(size).await?))
    }

    async fn save_image(&self, image: &str) -> Result<BoxRead> {
        let (door, host) = self.own_door()?;
        let output = self.there(host.save_image(image)).await?;
        Ok(only(Box::pin(Whole { output, door }), image))
    }

    async fn load_image(&self, tar: BoxRead) -> Result<String> {
        self.there(self.streams.load_image(tar)).await
    }

    async fn name_image(&self, image: &str, name: &str) -> Result<()> {
        self.there(self.calls.name_image(image, name)).await
    }

    async fn remove_image(&self, image: &str) -> Result<()> {
        self.there(self.calls.remove_image(image)).await
    }

    async fn platform(&self) -> Result<Option<String>> {
        self.there(self.calls.platform()).await
    }

    async fn disk(&self) -> Result<DiskSpace> {
        let output = self.link.run(DISK, b"", TIMEOUT).await?;
        if output.exit_code != 0 {
            let reason = String::from_utf8_lossy(&output.err).trim().to_owned();
            return Err(
                anyhow!("Docker on {} does not answer: {reason}", self.link.login().host).into()
            );
        }
        Ok(read_df(&String::from_utf8_lossy(&output.out)).context("df gave no answer")?)
    }
}

/// Reads the last line of `df -Pk`: name, blocks, used, free, percent, folder. Only the numbers
/// before the percent sign are sure to have no spaces.
fn read_df(output: &str) -> Option<DiskSpace> {
    let words: Vec<&str> = output.lines().last()?.split_whitespace().collect();
    let percent = words.iter().position(|word| {
        word.strip_suffix('%').is_some_and(|number| number.parse::<u8>().is_ok())
    })?;
    let bytes =
        |back: usize| Some(words.get(percent.checked_sub(back)?)?.parse::<u64>().ok()? * 1024);
    Some(DiskSpace { total_bytes: bytes(3)?, free_bytes: bytes(1)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_space_is_read_from_df() {
        let read = |line: &str| {
            read_df(&format!("Filesystem 1024-blocks Used Available Capacity Mounted on\n{line}\n"))
        };
        let expected = Some(DiskSpace { total_bytes: 1000 * 1024, free_bytes: 300 * 1024 });
        assert_eq!(read("/dev/sda1 1000 600 300 67% /"), expected);
        assert_eq!(read("//nas/my disk 1000 600 300 67% /mnt/my disk"), expected);
        assert_eq!(read("overlay - - - - /"), None);
        assert_eq!(read_df(""), None);
    }
}
