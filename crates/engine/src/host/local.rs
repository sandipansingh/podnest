use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, anyhow};
use async_trait::async_trait;
use bollard::{
    API_DEFAULT_VERSION, Docker,
    auth::DockerCredentials,
    container::LogOutput,
    errors::Error as DockerError,
    exec::{CreateExecOptions, StartExecOptions, StartExecResults},
    models::{
        ContainerCreateBody, ContainerInspectResponse, ContainerSummary, EndpointSettings,
        HealthConfig, HealthStatusEnum, HostConfig, HostConfigLogConfig, Mount, MountType,
        MountVolumeOptions, NetworkDisconnectRequest, NetworkingConfig, PortBinding,
        ResourcesUlimits, RestartPolicy, RestartPolicyNameEnum, VolumeCreateRequest,
    },
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, ExportImageOptions,
        ImportImageOptions, InspectImageOptions, InspectNetworkOptions,
        ListContainersOptionsBuilder, ListImagesOptionsBuilder, ListVolumesOptionsBuilder,
        LogsOptionsBuilder, RemoveContainerOptionsBuilder, RemoveImageOptions, RemoveVolumeOptions,
        RenameContainerOptionsBuilder, RestartContainerOptionsBuilder, StatsOptionsBuilder,
        StopContainerOptionsBuilder, TagImageOptionsBuilder,
    },
};
use futures_util::{StreamExt, TryStreamExt, stream, stream::BoxStream};
use podnest_actions::areas::gpu::ServerGpus;
use podnest_core::{
    Config, ContainerCommand, ContainerSpec, Error, Extras, HealthTest, LogLine, OrInternal, Port,
    Result, Stream, VolumePart, before_port,
};
use podnest_integrations::registries::Login;
use tokio::sync::OnceCell;
use tokio_util::io::{ReaderStream, StreamReader};

use super::{
    Apart, BoxRead, CHECK, ContainerState, ContainerUsage, DiskSpace, ENVIRONMENT, ExecOutput,
    Files, Folders, Health, Host, MANAGED, ServerUsage, SpaceOf, SpaceUsed, Task, apart, beside,
    check::{LOW_PORTS, check, check_labels, check_name},
    exec::Running,
    logs::{Lines, to_ms},
    on_server, owner, registry, space,
    usage::{of_container, of_server},
};
use crate::{
    build::{hidden, port_of},
    gpu::look,
    inspect::{Inside, OwnShell, ServerShell},
    network::{self, network_name},
};

/// How often an image is taken again if others take the same one at the same moment.
const TAKES: u32 = 20;

/// Of `exec`, which keeps it in memory. The app decides which program answers, and it may be one
/// that never stops.
pub(crate) const MOST_OUTPUT: usize = 32 * 1024 * 1024;
const DEFAULT_SOCKET: &str = "/var/run/docker.sock";
/// For everything that Docker should answer quickly.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Docker answers only after it has read a whole image.
const LOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Stops an app that starts processes without end. Real apps stay far below.
pub(crate) const MOST_PROCESSES: i64 = 4096;
/// Raw network access would let an app pretend to be its neighbour.
pub(crate) const RIGHTS_NO_APP_HAS: [&str; 2] = ["NET_RAW", "MKNOD"];

/// Docker on the server Podnest runs on.
pub struct LocalHost {
    socket: PathBuf,
    data_dir: PathBuf,
    /// Folders no app may mount.
    private: Vec<PathBuf>,
    /// The process that commands on the server step into.
    first_process: u32,
    /// Connected on first use, because Docker may start after engine.
    docker: OnceCell<Docker>,
}

impl LocalHost {
    /// Does not connect yet, so it works while Docker is stopped.
    pub fn new(socket: PathBuf, config: &Config) -> Self {
        let mut private = vec![socket.clone(), config.data_dir.clone()];
        for socket in [&config.engine_socket, &config.caddy_socket] {
            private.extend(socket.parent().map(PathBuf::from));
        }
        Self {
            socket,
            data_dir: config.data_dir.clone(),
            private,
            first_process: 1,
            docker: OnceCell::new(),
        }
    }

    /// Tests use a container as the server.
    #[doc(hidden)]
    pub fn with_first_process(self, first_process: u32) -> Self {
        Self { first_process, ..self }
    }

    /// Docker's usual socket, or the one in `DOCKER_HOST`.
    pub fn from_env(config: &Config) -> Result<Self> {
        let socket = match std::env::var("DOCKER_HOST") {
            Ok(address) if !address.is_empty() => {
                let path = address.strip_prefix("unix://").ok_or_else(|| {
                    Error::invalid("DOCKER_HOST", "DOCKER_HOST must start with unix://.")
                })?;
                path.into()
            }
            _ => DEFAULT_SOCKET.into(),
        };
        Ok(Self::new(socket, config))
    }

    async fn docker(&self) -> Result<&Docker> {
        let connect = async || {
            let socket = self.socket.to_str().context("the path is not text")?;
            let docker = Docker::connect_with_unix(socket, TIMEOUT.as_secs(), API_DEFAULT_VERSION)?;
            // Older versions of Docker refuse a client that asks for a newer one.
            anyhow::Ok(docker.negotiate_version().await?)
        };
        let docker = self.docker.get_or_try_init(connect).await;
        Ok(docker
            .with_context(|| format!("Docker does not answer at {}", self.socket.display()))?)
    }

    /// Looks a container up by its name or whole ID, whoever made it. Docker itself also takes the
    /// first characters of an ID.
    async fn inspect(&self, id: &str) -> Result<Option<ContainerInspectResponse>> {
        if id.is_empty() {
            return Ok(None);
        }
        match self.docker().await?.inspect_container(id, None).await {
            Ok(found) => {
                let name = found.name.as_deref().map(|name| name.trim_start_matches('/'));
                let is_meant = name == Some(id) || found.id.as_deref() == Some(id);
                Ok(is_meant.then_some(found))
            }
            Err(error) if status(&error) == Some(404) => Ok(None),
            // Several IDs start like that, so no container has it as its name.
            Err(error) if message(&error).contains("multiple IDs found") => Ok(None),
            Err(error) => Err(explain(error, "container")),
        }
    }

    /// Looks a container up and hides it if Podnest did not make it.
    async fn find(&self, id: &str) -> Result<Option<ContainerInspectResponse>> {
        Ok(self.inspect(id).await?.filter(|found| is_managed(labels_of(found))))
    }

    async fn run_command(
        &self,
        id: &str,
        command: &ContainerCommand,
        input: bool,
    ) -> Result<Running> {
        let (id, _) = self.find_id(id).await?;
        let docker = self.docker().await?.clone();
        let options = CreateExecOptions {
            attach_stdin: Some(input),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(command.args.clone()),
            user: command.user.clone(),
            env: Some(command.env.iter().map(|(k, v)| format!("{k}={}", v.expose())).collect()),
            ..Default::default()
        };
        let exec = docker.create_exec(&id, options).await.map_err(container_error)?;
        let started = docker.start_exec(&exec.id, None::<StartExecOptions>).await;
        match started.map_err(container_error)? {
            StartExecResults::Attached { output, input } => {
                Ok(Running { docker, id: exec.id, output, input })
            }
            StartExecResults::Detached => {
                Err(anyhow!("Docker did not attach to the command").into())
            }
        }
    }

    /// Docker's short list of the containers Podnest made.
    async fn summaries(&self, stopped_too: bool) -> Result<Vec<ContainerSummary>> {
        let only_ours = HashMap::from([("label", vec![format!("{MANAGED}=true")])]);
        let options =
            ListContainersOptionsBuilder::default().all(stopped_too).filters(&only_ours).build();
        self.docker().await?.list_containers(Some(options)).await.map_err(container_error)
    }

    async fn read_logs(
        &self,
        id: &str,
        options: LogsOptionsBuilder,
        since_ms: i64,
    ) -> Result<BoxStream<'static, Result<LogLine>>> {
        let (id, name) = self.find_id(id).await?;
        let options = options.stdout(true).stderr(true).timestamps(true).build();
        let docker = self.docker().await?.clone();
        let messages = Box::pin(docker.logs(&id, Some(options)));
        let state = Some((messages, Lines::new(name, since_ms)));
        let lines = stream::try_unfold(state, async |state| {
            let Some((mut messages, mut lines)) = state else { return Ok(None) };
            let batch = match messages.next().await {
                Some(Ok(output)) => {
                    let stream = match output {
                        LogOutput::StdErr { .. } => Stream::Err,
                        _ => Stream::Out,
                    };
                    lines.add(stream, &output.into_bytes()).into_iter().collect()
                }
                Some(Err(error)) => return Err(explain(error, "container")),
                None => return Ok(Some((lines.end(), None))),
            };
            Ok(Some((batch, Some((messages, lines)))))
        });
        Ok(lines.map_ok(|batch| stream::iter(batch.into_iter().map(Ok))).try_flatten().boxed())
    }

    /// The full ID and the name.
    async fn find_id(&self, id: &str) -> Result<(String, String)> {
        let state = self.state(id).await?.ok_or_else(|| Error::not_found("container"))?;
        Ok((state.id, state.name))
    }

    /// `check` is the ID of the backup that the volume is for, if it is made to check one.
    async fn ensure_volume(
        &self,
        name: &str,
        environment_id: &str,
        check: Option<&String>,
    ) -> Result<()> {
        let mut labels = labels(environment_id);
        labels.extend(check.map(|id| (CHECK.to_owned(), id.clone())));
        let docker = self.docker().await?;
        // Returns the existing volume if there is one.
        let volume = docker
            .create_volume(VolumeCreateRequest {
                name: Some(name.to_owned()),
                labels: Some(labels),
                ..Default::default()
            })
            .await
            .map_err(|error| explain(error, "volume"))?;
        // The name may come from a person, such as in a Compose file.
        if is_managed(Some(&volume.labels))
            && volume.labels.get(ENVIRONMENT).is_some_and(|owner| owner == environment_id)
        {
            return Ok(());
        }
        Err(Error::conflict(format!(
            "The volume {name} already exists on this server and belongs to something else."
        )))
    }

    /// Gives the files of volumes to the owners that the container asks for.
    async fn give_volumes(&self, spec: &ContainerSpec) -> Result<()> {
        if spec.extras.owners.0.is_empty() {
            return Ok(());
        }
        self.pull_image(beside::IMAGE).await?;
        owner::give_all(self.docker().await?, &spec.extras.owners.0).await
    }

    /// `true` if the network exists as asked.
    async fn has_network(&self, name: &str, subnet: &str) -> Result<bool> {
        let docker = self.docker().await?;
        let network = match docker.inspect_network(name, None::<InspectNetworkOptions>).await {
            Ok(network) => network,
            Err(error) if status(&error) == Some(404) => return Ok(false),
            Err(error) => return Err(explain(error, "network")),
        };
        if !is_managed(network.labels.as_ref()) {
            return Err(Error::conflict(format!(
                "The network {name} already exists on this server and does not belong to Podnest."
            )));
        }
        let ranges = network.ipam.and_then(|ipam| ipam.config).unwrap_or_default();
        if ranges.iter().any(|range| range.subnet.as_deref() == Some(subnet)) {
            return Ok(true);
        }
        Err(Error::conflict(format!("The network {name} already exists with another range.")))
    }
}

#[async_trait]
impl Host for LocalHost {
    async fn ensure_network(&self, environment_id: &str, subnet: &str) -> Result<()> {
        let name = network_name(environment_id);
        if self.has_network(&name, subnet).await? {
            return Ok(());
        }
        let network = network::request(&name, subnet, labels(environment_id))?;
        match self.docker().await?.create_network(network).await {
            Ok(_) => Ok(()),
            // Somebody else made it in between.
            Err(error) if status(&error) == Some(409) => {
                match self.has_network(&name, subnet).await? {
                    true => Ok(()),
                    false => Err(explain(error, "network")),
                }
            }
            Err(error) if error.to_string().contains("overlaps") => Err(Error::conflict(format!(
                "The address range {subnet} is already used on this server."
            ))),
            Err(error) => Err(explain(error, "network")),
        }
    }

    async fn start(&self, spec: &ContainerSpec) -> Result<String> {
        check(spec, &self.private)?;
        let docker = self.docker().await?;
        let network = network_name(&spec.environment_id);
        // Docker's own message would only come after the container is made.
        if !spec.offline && spec.host_network.is_none() {
            docker
                .inspect_network(&network, None::<InspectNetworkOptions>)
                .await
                .map_err(|error| explain(error, "environment's network"))?;
        }
        let image = docker
            .inspect_image(&spec.image, None::<InspectImageOptions>)
            .await
            .map_err(|error| explain(error, "image"))?;
        let image_labels = image.config.and_then(|config| config.labels).unwrap_or_default();
        let mut all_labels = check_labels(&spec.labels, &image_labels)?;
        // Podnest's own labels win, so that nobody can hide a container from it.
        all_labels.extend(labels(&spec.environment_id));
        // Also never one that somebody wrote into a Compose file.
        all_labels.remove(super::HOST_NETWORK);
        all_labels.extend(spec.host_network.clone().map(|id| (super::HOST_NETWORK.to_owned(), id)));
        let named = spec.mounts.iter().map(|mount| &mount.source);
        let named = named.filter(|source| !source.starts_with('/'));
        for volume in named.chain(spec.extras.parts.iter().map(|part| &part.volume)) {
            self.ensure_volume(volume, &spec.environment_id, spec.labels.get(CHECK)).await?;
        }

        let info = docker.info().await.map_err(|error| explain(error, "server"))?;
        let runtime = runtime(info.default_runtime.as_deref());

        let options = CreateContainerOptionsBuilder::default().name(&spec.name).build();
        let created = docker
            .create_container(Some(options), body(spec, network, all_labels, runtime))
            .await
            .map_err(|error| explain(error, "image"))?;
        // Docker has copied the files of the image into an empty volume by now.
        if let Err(error) = self.give_volumes(spec).await {
            if let Err(error) = self.remove(&created.id).await {
                tracing::warn!("{} could not be removed after a failed start: {error}", spec.name);
            }
            return Err(error);
        }
        if let Err(error) = docker.start_container(&created.id, None).await {
            // Otherwise its name would be taken at the next try.
            if let Err(error) = self.remove(&created.id).await {
                tracing::warn!("{} could not be removed after a failed start: {error}", spec.name);
            }
            let reason = message(&error);
            if let Some(port) = taken_port(&reason, &spec.ports) {
                return Err(Error::conflict(format!(
                    "The server's port {} is already in use. Please choose another one.",
                    port.server
                )));
            }
            if let Some(address) = missing_address(&reason, &spec.ports) {
                return Err(Error::conflict(format!(
                    "The server does not have the address {address} now. Is the VPN on?"
                )));
            }
            return Err(match status(&error) {
                // A program that is missing in the image, a wrong folder and the like. The person
                // can fix these, so they see Docker's reason.
                Some(400 | 404 | 500) => {
                    Error::conflict(format!("The container could not start: {reason}"))
                }
                _ => explain(error, "container"),
            });
        }
        Ok(created.id)
    }

    async fn stop(&self, id: &str, grace: Duration) -> Result<()> {
        let (id, _) = self.find_id(id).await?;
        let seconds = i32::try_from(grace.as_secs()).unwrap_or(i32::MAX);
        let options = StopContainerOptionsBuilder::default().t(seconds).build();
        // Docker answers when the container has stopped.
        let docker = self.docker().await?.clone().with_timeout(grace.saturating_add(TIMEOUT));
        docker.stop_container(&id, Some(options)).await.map_err(|e| explain(e, "container"))?;
        Ok(())
    }

    async fn restart(&self, id: &str, grace: Duration) -> Result<()> {
        let (id, _) = self.find_id(id).await?;
        let seconds = i32::try_from(grace.as_secs()).unwrap_or(i32::MAX);
        let options = RestartContainerOptionsBuilder::default().t(seconds).build();
        let docker = self.docker().await?.clone().with_timeout(grace.saturating_add(TIMEOUT));
        docker.restart_container(&id, Some(options)).await.map_err(|e| explain(e, "container"))
    }

    async fn rename(&self, id: &str, name: &str) -> Result<()> {
        check_name("name", name)?;
        let (id, _) = self.find_id(id).await?;
        let options = RenameContainerOptionsBuilder::default().name(name).build();
        let docker = self.docker().await?;
        docker.rename_container(&id, options).await.map_err(|e| explain(e, "container"))
    }

    async fn remove(&self, id: &str) -> Result<()> {
        let ours = |found: &_| is_managed(labels_of(found)) || apart::is_apart(labels_of(found));
        let found = self.inspect(id).await?.filter(ours);
        let Some(id) = found.and_then(|found| found.id) else { return Ok(()) };
        // `v` removes only volumes without a name, which nobody could find again.
        let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
        match self.docker().await?.remove_container(&id, Some(options)).await {
            Err(error) if status(&error) != Some(404) => Err(explain(error, "container")),
            _ => Ok(()),
        }
    }

    async fn state(&self, id: &str) -> Result<Option<ContainerState>> {
        Ok(self.find(id).await?.map(to_state))
    }

    async fn folders(&self, id: &str, env: &[&str]) -> Result<Option<Folders>> {
        let Some(found) = self.find(id).await? else { return Ok(None) };
        let volumes = found.mounts.unwrap_or_default().into_iter().filter_map(|mount| {
            // Docker names a volume without a name with 64 random digits.
            let name = mount.name.filter(|name| !is_random(name));
            Some((mount.destination?, name))
        });
        let config = found.config.unwrap_or_default();
        Ok(Some(Folders {
            env: pick(config.env.unwrap_or_default(), env),
            volumes: volumes.collect(),
        }))
    }

    async fn image_folders(&self, image: &str, env: &[&str]) -> Result<Folders> {
        let found = self.docker().await?.inspect_image(image, None::<InspectImageOptions>).await;
        let config = found.map_err(|error| explain(error, "image"))?.config.unwrap_or_default();
        let volumes = config.volumes.unwrap_or_default().into_iter().map(|place| (place, None));
        Ok(Folders { env: pick(config.env.unwrap_or_default(), env), volumes: volumes.collect() })
    }

    async fn list(&self) -> Result<Vec<ContainerState>> {
        // The list lacks exit codes and restarts. Containers that vanish meanwhile are left out.
        stream::iter(self.summaries(true).await?.into_iter().filter_map(|container| container.id))
            .map(async |id| self.state(&id).await)
            .buffered(8)
            .try_filter_map(async |state| Ok(state))
            .try_collect()
            .await
    }

    async fn logs(
        &self,
        id: &str,
        since_ms: i64,
        follow: bool,
    ) -> Result<BoxStream<'static, Result<LogLine>>> {
        let since = i32::try_from(since_ms.max(0) / 1000).unwrap_or(i32::MAX);
        let options = LogsOptionsBuilder::default().since(since).follow(follow);
        self.read_logs(id, options, since_ms).await
    }

    async fn last_logs(&self, id: &str, lines: u32) -> Result<BoxStream<'static, Result<LogLine>>> {
        self.read_logs(id, LogsOptionsBuilder::default().tail(&lines.to_string()), 0).await
    }

    async fn exec(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        self.exec_with(id, &ContainerCommand::new(command)).await
    }

    async fn exec_with(&self, id: &str, command: &ContainerCommand) -> Result<ExecOutput> {
        let mut running = self.run_command(id, command, false).await?;
        let mut result = ExecOutput::default();
        while let Some(part) = running.next().await.map_err(container_error)? {
            match part {
                LogOutput::StdErr { message } => result.err.extend_from_slice(&message),
                part => result.out.extend_from_slice(&part.into_bytes()),
            }
            if result.out.len() + result.err.len() > MOST_OUTPUT {
                return Err(Error::conflict("The command wrote too much, so it was given up."));
            }
        }
        result.exit_code = running.exit_code().await?;
        Ok(result)
    }

    async fn run_beside(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        let (id, name) = self.find_id(id).await?;
        self.pull_image(beside::IMAGE).await?;
        beside::run(self.docker().await?, beside::IMAGE, &id, &name, command).await
    }

    async fn run_beside_with_https(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        let (id, name) = self.find_id(id).await?;
        self.pull_image(beside::WITH_HTTPS).await?;
        beside::run(self.docker().await?, beside::WITH_HTTPS, &id, &name, command).await
    }

    async fn run_apart(&self, wanted: &Apart) -> Result<ExecOutput> {
        let files = match &wanted.files {
            None => None,
            Some(Files::OfImage(name)) => Some(name.clone()),
            Some(Files::OfContainer(id)) => {
                let found = self.find(id).await?.ok_or_else(|| Error::not_found("container"))?;
                Some(found.image.context("Docker does not say which image a container has")?)
            }
        };
        self.ensure_volume(&wanted.volume, apart::OWNER, None).await?;
        apart::run(self.docker().await?, wanted, files).await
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
        Ok(self.run_command(id, command, input.is_some()).await?.into_read(input))
    }

    async fn save_image(&self, image: &str) -> Result<BoxRead> {
        let docker = self.docker().await?;
        // Otherwise a missing one would only show while it is read.
        docker
            .inspect_image(image, None::<InspectImageOptions>)
            .await
            .map_err(|error| explain(error, "image"))?;
        let docker = docker.clone().with_timeout(LOAD_TIMEOUT);
        let tar =
            docker.export_image(image, None::<ExportImageOptions>).map_err(std::io::Error::other);
        Ok(Box::pin(StreamReader::new(Box::pin(tar))))
    }

    async fn run_on_server(&self, task: Task, command: &[String]) -> Result<BoxRead> {
        self.pull_image(on_server::IMAGE).await?;
        on_server::run(self.docker().await?, self.first_process, task, command).await
    }

    async fn make_on_server(&self, task: Task, command: &[String]) -> Result<String> {
        self.pull_image(on_server::IMAGE).await?;
        on_server::make(self.docker().await?, self.first_process, task, command).await
    }

    async fn for_sandboxes(&self) -> Result<[Docker; 2]> {
        let docker = self.docker().await?;
        Ok([docker.clone(), docker.clone()])
    }

    async fn load_image(&self, tar: BoxRead) -> Result<String> {
        let docker = self.docker().await?;
        let mut answers = Box::pin(docker.clone().with_timeout(LOAD_TIMEOUT).import_image_stream(
            ImportImageOptions::default(),
            ReaderStream::with_capacity(tar, 64 * 1024),
            None,
        ));
        let mut loaded = None;
        while let Some(answer) = answers.try_next().await.map_err(|e| explain(e, "image"))? {
            let text = answer.stream.unwrap_or_default();
            // "Loaded image: name:tag", or "Loaded image ID: sha256:…" for one without a name.
            if let Some((_, name)) = text.trim().split_once(": ")
                && text.starts_with("Loaded image")
            {
                loaded = Some(name.to_owned());
            }
        }
        let name = loaded.context("the file holds no image")?;
        let image = docker
            .inspect_image(&name, None::<InspectImageOptions>)
            .await
            .map_err(|error| explain(error, "image"))?;
        Ok(image.id.context("Docker returned an image without an ID")?)
    }

    async fn pull_image(&self, image: &str) -> Result<()> {
        not_ours(image)?;
        let docker = self.docker().await?;
        if has_image(docker, image).await? { Ok(()) } else { download(docker, image, None).await }
    }

    async fn take_image(
        &self,
        image: &str,
        login: Option<&Login>,
        name: &str,
    ) -> Result<Option<u16>> {
        not_ours(image)?;
        let docker = self.docker().await?;
        let (repo, tag) = name.rsplit_once(':').context("the second name has no tag")?;
        for more in (0..TAKES).rev() {
            let there = has_image(docker, image).await?;
            download(docker, image, login).await?;
            let options = TagImageOptionsBuilder::default().repo(repo).tag(tag).build();
            match docker.tag_image(image, Some(options)).await {
                Ok(()) if there => break,
                // Otherwise it would stay on the disk for ever.
                Ok(()) => {
                    self.remove_image(image).await?;
                    break;
                }
                // Another app that takes the same image just removed its first name. That one is
                // done, so each time there is one less.
                Err(error) if status(&error) == Some(404) && more > 0 => {}
                Err(error) => return Err(explain(error, "image")),
            }
        }
        let found = docker
            .inspect_image(name, None::<InspectImageOptions>)
            .await
            .map_err(|error| explain(error, "image"))?;
        let config = found.config.unwrap_or_default();
        let env = config.env.unwrap_or_default();
        Ok(port_of(&env, &config.exposed_ports.unwrap_or_default()))
    }

    async fn image_id(&self, name: &str) -> Result<Option<String>> {
        match self.docker().await?.inspect_image(name, None::<InspectImageOptions>).await {
            Ok(image) => Ok(image.id),
            Err(error) if status(&error) == Some(404) => Ok(None),
            Err(error) => Err(explain(error, "image")),
        }
    }

    async fn remove_volume(&self, name: &str) -> Result<()> {
        if name.is_empty() {
            return Ok(());
        }
        let docker = self.docker().await?;
        let removed = match docker.inspect_volume(name).await {
            Ok(volume) if !is_managed(Some(&volume.labels)) => return Ok(()),
            Ok(_) => docker.remove_volume(name, None::<RemoveVolumeOptions>).await,
            Err(error) => Err(error),
        };
        match removed {
            Err(error) if status(&error) != Some(404) => Err(explain(error, "volume")),
            _ => Ok(()),
        }
    }

    async fn check_volumes(&self) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
        let labels = vec![format!("{MANAGED}=true"), CHECK.to_owned()];
        let of_checks = HashMap::from([("label", labels)]);
        let options = ListVolumesOptionsBuilder::default().filters(&of_checks).build();
        let found = self.docker().await?.list_volumes(Some(options)).await;
        let found = found.map_err(|error| explain(error, "volume"))?.volumes.unwrap_or_default();
        Ok(found.into_iter().map(|one| (one.name, one.labels.into_iter().collect())).collect())
    }

    async fn volumes(&self, environment_id: &str) -> Result<Vec<String>> {
        let only_ours = HashMap::from([(
            "label",
            vec![format!("{MANAGED}=true"), format!("{ENVIRONMENT}={environment_id}")],
        )]);
        let options = ListVolumesOptionsBuilder::default().filters(&only_ours).build();
        let found = self.docker().await?.list_volumes(Some(options)).await;
        let found = found.map_err(|error| explain(error, "volume"))?.volumes.unwrap_or_default();
        Ok(found.into_iter().map(|volume| volume.name).collect())
    }

    async fn users_of(&self, volume: &str) -> Result<Vec<(String, Option<String>)>> {
        let with_it = HashMap::from([("volume", vec![volume])]);
        let options = ListContainersOptionsBuilder::default().filters(&with_it).build();
        let found = self.docker().await?.list_containers(Some(options)).await;
        let found = found.map_err(|error| explain(error, "container"))?;
        let user = |container: ContainerSummary| {
            let service =
                container.labels.and_then(|mut labels| labels.remove(crate::deploy::SERVICE));
            let name = container.names.unwrap_or_default().into_iter().next().unwrap_or_default();
            (name.trim_start_matches('/').to_owned(), service)
        };
        Ok(found.into_iter().map(user).collect())
    }

    async fn images(&self, name: &str) -> Result<Vec<String>> {
        // Without a name, Docker would list all.
        if name.is_empty() {
            return Ok(Vec::new());
        }
        let named = HashMap::from([("reference", vec![name])]);
        let options = ListImagesOptionsBuilder::default().filters(&named).build();
        let found = self.docker().await?.list_images(Some(options)).await;
        let tags = found.map_err(|error| explain(error, "image"))?.into_iter();
        // The same image may have other names too.
        let version = |tag: &String| {
            tag.strip_prefix(name).is_some_and(|rest| rest.starts_with(':') && !rest.contains('/'))
        };
        Ok(tags.flat_map(|image| image.repo_tags).filter(version).collect())
    }

    async fn remove_network(&self, environment_id: &str, caddy: &str) -> Result<()> {
        let name = network_name(environment_id);
        let docker = self.docker().await?;
        match docker.inspect_network(&name, None::<InspectNetworkOptions>).await {
            Ok(network) if is_managed(network.labels.as_ref()) => {}
            Ok(_) => return Ok(()),
            Err(error) if status(&error) == Some(404) => return Ok(()),
            Err(error) => return Err(explain(error, "network")),
        }
        // The network itself names only the containers that run.
        let in_it = HashMap::from([("network", vec![name.as_str()])]);
        let options = ListContainersOptionsBuilder::default().all(true).filters(&in_it).build();
        let found = docker.list_containers(Some(options)).await.map_err(container_error)?;
        let is_caddy = |container: &ContainerSummary| {
            let names = container.names.as_deref().unwrap_or_default();
            names.iter().any(|name| name.trim_start_matches('/') == caddy)
        };
        if let Some(other) = found.iter().find(|container| !is_caddy(container)) {
            let other = other.names.as_deref().unwrap_or_default().join(" ");
            return Err(Error::conflict(format!(
                "The network {name} is still used by the container {}.",
                other.trim_start_matches('/')
            )));
        }
        if !found.is_empty() {
            let leave = NetworkDisconnectRequest { container: caddy.to_owned(), force: Some(true) };
            match docker.disconnect_network(&name, leave).await {
                Err(error) if status(&error) != Some(404) => return Err(explain(error, "network")),
                _ => {}
            }
        }
        match docker.remove_network(&name).await {
            Err(error) if status(&error) != Some(404) => Err(explain(error, "network")),
            _ => Ok(()),
        }
    }

    async fn name_image(&self, image: &str, name: &str) -> Result<()> {
        let (repo, tag) = name.rsplit_once(':').context("the second name has no tag")?;
        let options = TagImageOptionsBuilder::default().repo(repo).tag(tag).build();
        let named = self.docker().await?.tag_image(image, Some(options)).await;
        named.map_err(|error| explain(error, "image"))
    }

    async fn remove_image(&self, image: &str) -> Result<()> {
        match self.docker().await?.remove_image(image, None::<RemoveImageOptions>, None).await {
            Err(error) if status(&error) != Some(404) => Err(explain(error, "image")),
            _ => Ok(()),
        }
    }

    async fn platform(&self) -> Result<Option<String>> {
        platform_of(self.docker().await?).await
    }

    async fn gpus(&self) -> Result<ServerGpus> {
        self.pull_image(look::IMAGE).await?;
        look::look(self.docker().await?).await
    }

    async fn disk(&self) -> Result<DiskSpace> {
        let images = self.image_disk().await?;
        let Some(data_dir) = self.data_dir.ancestors().find(|dir| dir.exists()) else {
            return Ok(images);
        };
        let data = space_of(data_dir)?;
        Ok(if data.free_bytes < images.free_bytes { data } else { images })
    }

    async fn image_disk(&self) -> Result<DiskSpace> {
        let info = self.docker().await?.info().await.map_err(|error| explain(error, "server"))?;
        space_of(seen(info.docker_root_dir.as_deref().map(Path::new)))
    }

    async fn space(&self, of: SpaceOf<'_>) -> Result<SpaceUsed> {
        if !of.volumes.is_empty() {
            self.pull_image(beside::IMAGE).await?;
        }
        let docker = self.docker().await?.clone().with_timeout(space::LONGEST + TIMEOUT);
        space::measure(&docker, of).await
    }

    async fn usage(&self) -> Result<Vec<ContainerUsage>> {
        let docker = self.docker().await?;
        // One reading each. Otherwise Docker waits a second to compare two.
        let options = StatsOptionsBuilder::default().stream(false).one_shot(true).build();
        let usage = async |container: ContainerSummary| {
            let id = container.id.unwrap_or_default();
            let stats = docker.stats(&id, Some(options.clone())).try_next().await;
            let name = container.names.unwrap_or_default().into_iter().next().unwrap_or_default();
            let container = ContainerUsage {
                id,
                name: name.trim_start_matches('/').to_owned(),
                labels: container.labels.unwrap_or_default().into_iter().collect(),
                ..Default::default()
            };
            match stats {
                Ok(stats) => Ok(stats.and_then(|stats| of_container(container, stats))),
                // It was removed meanwhile.
                Err(error) if status(&error) == Some(404) => Ok(None),
                Err(error) => Err(container_error(error)),
            }
        };
        stream::iter(self.summaries(false).await?)
            .map(usage)
            .buffered(8)
            .try_filter_map(async |usage| Ok(usage))
            .try_collect()
            .await
    }

    async fn server_usage(&self) -> Result<ServerUsage> {
        let stat = tokio::fs::read_to_string("/proc/stat").await?;
        let meminfo = tokio::fs::read_to_string("/proc/meminfo").await?;
        Ok(of_server(&stat, &meminfo).context("/proc has an unknown format")?)
    }

    async fn inside(&self) -> Result<Inside> {
        let docker = self.docker().await?.clone();
        Ok(Inside { streams: docker.clone(), docker, socket: self.socket.clone() })
    }

    async fn shell(&self, size: (u16, u16)) -> Result<ServerShell> {
        Ok(ServerShell::Own(OwnShell::open(self, size).await?))
    }
}

pub(crate) fn labels(environment_id: &str) -> HashMap<String, String> {
    HashMap::from([
        (MANAGED.to_owned(), "true".to_owned()),
        (ENVIRONMENT.to_owned(), environment_id.to_owned()),
    ])
}

fn labels_of(found: &ContainerInspectResponse) -> Option<&HashMap<String, String>> {
    found.config.as_ref()?.labels.as_ref()
}

fn is_managed(labels: Option<&HashMap<String, String>>) -> bool {
    labels.and_then(|labels| labels.get(MANAGED)).is_some_and(|value| value == "true")
}

/// With NVIDIA's runtime as Docker's default, any container could take every card with an env var.
/// Another default stays, because the owner may have chosen a stricter one.
pub(crate) fn runtime(usual: Option<&str>) -> Option<String> {
    usual.is_some_and(|name| name.starts_with("nvidia")).then(|| "runc".to_owned())
}

fn body(
    spec: &ContainerSpec,
    network: String,
    labels: HashMap<String, String>,
    runtime: Option<String>,
) -> ContainerCreateBody {
    // Docker sets this itself for an app with cards.
    let others = |name: &&String| spec.extras.gpus.is_empty() || *name != "NVIDIA_VISIBLE_DEVICES";
    let env = spec
        .env
        .iter()
        .filter(|(name, _)| others(name))
        .map(|(name, value)| format!("{name}={}", value.expose()));
    let mut ports: HashMap<String, Option<Vec<PortBinding>>> = HashMap::new();
    for port in &spec.ports {
        let host_ip = match port.address {
            _ if port.local_only => Some("127.0.0.1".to_owned()),
            address => address.map(|address| address.to_string()),
        };
        let binding = PortBinding { host_port: Some(port.server.to_string()), host_ip };
        let protocol = if port.udp { "udp" } else { "tcp" };
        let of_container = ports.entry(format!("{}/{protocol}", port.container)).or_default();
        of_container.get_or_insert_default().push(binding);
    }
    let extras = &spec.extras;
    let links = extras.links.iter().map(|(container, name)| format!("{container}:{name}"));
    let endpoint = EndpointSettings {
        aliases: Some(spec.aliases.clone()),
        links: Some(links.collect()),
        ..Default::default()
    };
    let mut drop_rights: Vec<String> = RIGHTS_NO_APP_HAS.map(str::to_owned).into();
    drop_rights.extend(extras.drop_rights.iter().cloned());
    if spec.host_network.is_some() {
        drop_rights.push(LOW_PORTS.to_owned());
    }
    let mounts = spec.mounts.iter().map(to_mount).chain(extras.parts.iter().map(to_part));
    let restart = match extras.only_after_failure {
        true => RestartPolicyNameEnum::ON_FAILURE,
        // Not "always": an app that was put to sleep stays asleep after a reboot.
        false => RestartPolicyNameEnum::UNLESS_STOPPED,
    };
    ContainerCreateBody {
        image: Some(spec.image.clone()),
        env: Some(env.collect()),
        entrypoint: spec.entrypoint.clone(),
        cmd: spec.command.clone(),
        labels: Some(labels),
        healthcheck: extras.health.as_ref().map(to_health),
        hostname: extras.hostname.clone(),
        user: extras.user.clone(),
        working_dir: extras.working_dir.clone(),
        tty: Some(extras.tty),
        open_stdin: Some(extras.stdin),
        stop_signal: extras.stop_signal.clone(),
        stop_timeout: extras.stop_seconds.map(Into::into),
        exposed_ports: Some(ports.keys().cloned().collect()),
        host_config: Some(HostConfig {
            network_mode: Some(match (spec.offline, spec.host_network.is_some()) {
                (true, _) => "none".to_owned(),
                (_, true) => "host".to_owned(),
                _ => network.clone(),
            }),
            memory: Some(spec.memory_mb as i64 * 1024 * 1024),
            nano_cpus: spec.cpu_milli.map(|milli| milli as i64 * 1_000_000),
            pids_limit: Some(MOST_PROCESSES),
            mounts: Some(mounts.collect()),
            port_bindings: Some(ports.clone()),
            privileged: Some(false),
            security_opt: Some(vec!["no-new-privileges".into()]),
            cap_drop: Some(drop_rights),
            cap_add: Some(extras.keep_rights.clone()),
            tmpfs: Some(extras.tmpfs.clone().into_iter().collect()),
            shm_size: extras.shm_bytes.map(|bytes| bytes as i64),
            ulimits: Some(to_ulimits(extras)),
            sysctls: Some(extras.sysctls.clone().into_iter().collect()),
            extra_hosts: Some(extras.hosts.clone()),
            init: Some(extras.init),
            runtime,
            device_requests: (!extras.gpus.is_empty()).then(|| vec![look::request(&extras.gpus)]),
            readonly_rootfs: Some(extras.read_only),
            restart_policy: spec
                .restart
                .then(|| RestartPolicy { name: Some(restart), ..Default::default() }),
            log_config: Some(HostConfigLogConfig {
                typ: Some("json-file".into()),
                config: Some(HashMap::from([
                    ("max-size".into(), "10m".into()),
                    ("max-file".into(), "3".into()),
                ])),
            }),
            ..Default::default()
        }),
        networking_config: (!spec.offline && spec.host_network.is_none()).then(|| {
            NetworkingConfig { endpoints_config: Some(HashMap::from([(network, endpoint)])) }
        }),
        ..Default::default()
    }
}

pub(crate) fn to_ulimits(extras: &Extras) -> Vec<ResourcesUlimits> {
    let one = |(name, soft, hard): &(String, i64, i64)| ResourcesUlimits {
        name: Some(name.clone()),
        soft: Some(*soft),
        hard: Some(*hard),
    };
    extras.ulimits.iter().map(one).collect()
}

pub(crate) fn to_mount(mount: &podnest_core::Mount) -> Mount {
    let folder = mount.source.starts_with('/');
    Mount {
        source: Some(mount.source.clone()),
        target: Some(mount.target.clone()),
        typ: Some(if folder { MountType::BIND } else { MountType::VOLUME }),
        read_only: Some(mount.read_only),
        ..Default::default()
    }
}

pub(crate) fn to_part(part: &VolumePart) -> Mount {
    Mount {
        source: Some(part.volume.clone()),
        target: Some(part.target.clone()),
        typ: Some(MountType::VOLUME),
        read_only: Some(part.read_only),
        volume_options: Some(MountVolumeOptions {
            subpath: Some(part.path.clone()),
            no_copy: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(crate) fn to_health(health: &HealthTest) -> HealthConfig {
    let nanos = |ms: u64| Some(ms as i64 * 1_000_000);
    HealthConfig {
        test: Some(health.test.clone()),
        interval: nanos(health.interval_ms),
        timeout: nanos(health.timeout_ms),
        start_period: nanos(health.start_ms),
        retries: Some(health.retries.into()),
        ..Default::default()
    }
}

fn is_random(volume: &str) -> bool {
    volume.len() == 64 && volume.chars().all(|c| c.is_ascii_hexdigit())
}

/// Some of the env vars, without the others, which can be secret.
fn pick(all: Vec<String>, names: &[&str]) -> BTreeMap<String, String> {
    let all = all.iter().filter_map(|line| line.split_once('='));
    all.filter(|(name, _)| names.contains(name))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn to_state(found: ContainerInspectResponse) -> ContainerState {
    let state = found.state.unwrap_or_default();
    // Between two tries it is not running, but it is not over either.
    let running = state.running == Some(true) && state.restarting != Some(true);
    // Docker writes the year 1 for "never".
    let started = state.started_at.as_ref().is_some_and(|time| !time.starts_with("0001-"));
    let config = found.config.unwrap_or_default();
    let labels = config.labels.unwrap_or_default();
    ContainerState {
        id: found.id.unwrap_or_default(),
        name: found.name.unwrap_or_default().trim_start_matches('/').to_owned(),
        made_ms: found.created.as_deref().and_then(to_ms).unwrap_or_default(),
        running,
        restarting: state.restarting == Some(true),
        exit_code: state.exit_code.filter(|_| started && !running),
        restarts: found.restart_count.unwrap_or_default().try_into().unwrap_or_default(),
        out_of_memory: state.oom_killed == Some(true),
        health: state.health.and_then(|health| health.status).filter(|_| running).and_then(
            |status| match status {
                HealthStatusEnum::STARTING => Some(Health::Starting),
                HealthStatusEnum::HEALTHY => Some(Health::Healthy),
                HealthStatusEnum::UNHEALTHY => Some(Health::Unhealthy),
                HealthStatusEnum::NONE | HealthStatusEnum::EMPTY => None,
            },
        ),
        labels: labels.into_iter().collect::<BTreeMap<_, _>>(),
        stop_seconds: config.stop_timeout.and_then(|seconds| seconds.try_into().ok()),
    }
}

fn status(error: &DockerError) -> Option<u16> {
    match error {
        DockerError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

fn message(error: &DockerError) -> String {
    match error {
        DockerError::DockerResponseServerError { message, .. } => message.trim().to_owned(),
        error => error.to_string(),
    }
}

/// The address that Docker could not use, because no network card has it.
fn missing_address(reason: &str, ports: &[Port]) -> Option<IpAddr> {
    let missing = reason.contains("cannot assign requested address");
    let mut all = ports.iter().filter_map(|port| port.address);
    all.find(|address| missing && reason.contains(&before_port(*address)))
}

/// The port that Docker could not open because something else has it.
fn taken_port<'p>(reason: &str, ports: &'p [Port]) -> Option<&'p Port> {
    if !["already allocated", "already in use"].iter().any(|taken| reason.contains(taken)) {
        return None;
    }
    // Newer versions write the container's own address behind it, which can hold another's port.
    let start = |rest: &str| {
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        rest[..end].parse().ok()
    };
    let own = ports.iter().filter_map(|port| port.address).map(before_port);
    let addresses = ["0.0.0.0:", "[::]:", ":::", "127.0.0.1:"].map(str::to_owned);
    let named: Vec<u16> = addresses
        .into_iter()
        .chain(own)
        .flat_map(|any| reason.split(&any).skip(1).filter_map(start).collect::<Vec<_>>())
        .collect();
    ports.iter().find(|port| named.contains(&port.server))
}

pub(super) fn container_error(error: DockerError) -> Error {
    explain(error, "container")
}

/// `what` is what the request was about, in plain words.
fn explain(error: DockerError, what: &str) -> Error {
    match status(&error) {
        Some(404) => Error::not_found(what),
        Some(409) => Error::conflict(message(&error)),
        Some(400) => Error::invalid(what, message(&error)),
        _ => Error::Internal(anyhow::Error::new(error).context("Docker")),
    }
}

/// Docker's folder if it can be seen. It is hidden inside a container, but what the container itself
/// writes lies there, so its own root tells how full that disk is.
fn seen(docker_dir: Option<&Path>) -> &Path {
    docker_dir.filter(|dir| dir.exists()).unwrap_or(Path::new("/"))
}

fn space_of(dir: &Path) -> Result<DiskSpace> {
    let disk = rustix::fs::statvfs(dir).internal()?;
    Ok(DiskSpace {
        total_bytes: disk.f_blocks * disk.f_frsize,
        free_bytes: disk.f_bavail * disk.f_frsize,
    })
}

/// The images of apps have names that only Podnest may use. Otherwise a team could start the app of
/// another one, or a download could replace it.
fn not_ours(image: &str) -> Result<()> {
    let short = image.strip_prefix("index.").unwrap_or(image);
    if short.strip_prefix("docker.io/").unwrap_or(short).starts_with("podnest-app/") {
        return Err(refused(image, "has a name that is used by Podnest."));
    }
    Ok(())
}

fn refused(image: &str, reason: &str) -> Error {
    Error::invalid("image", format!("The image \"{image}\" {reason}"))
}

/// Whether there is an image with this name. The ID of one does not count, because it can be the
/// app of another team.
pub(super) async fn has_image(docker: &Docker, image: &str) -> Result<bool> {
    if image.is_empty() {
        return Ok(false);
    }
    match docker.inspect_image(image, None::<InspectImageOptions>).await {
        Ok(found) => {
            let bare = |id: &str| id.trim_start_matches("sha256:").to_owned();
            Ok(!bare(&found.id.unwrap_or_default()).starts_with(&bare(image)))
        }
        Err(error) if matches!(status(&error), Some(400 | 404)) => Ok(false),
        Err(error) => Err(explain(error, "image")),
    }
}

async fn platform_of(docker: &Docker) -> Result<Option<String>> {
    let version = docker.version().await.map_err(|error| explain(error, "server"))?;
    Ok(version.os.zip(version.arch).map(|(os, arch)| format!("{os}/{arch}")))
}

/// Downloads an image, even if there is one with this name already.
pub(super) async fn download(docker: &Docker, image: &str, login: Option<&Login>) -> Result<()> {
    let has_login = login.is_some();
    if image.is_empty() {
        return Err(refused(image, "has no name."));
    }
    // Without a tag, Docker would download every version there is.
    let last_part = image.rsplit('/').next().unwrap_or(image);
    let tag = if last_part.contains([':', '@']) { "" } else { "latest" };
    let options = CreateImageOptionsBuilder::default().from_image(image).tag(tag).build();
    let hidden = login.map(hidden).unwrap_or_default();
    let login = login.map(|login| DockerCredentials {
        username: Some(login.username.clone()),
        password: Some(login.password.expose().to_owned()),
        serveraddress: Some(login.registry.clone()),
        ..Default::default()
    });
    let progress = async {
        let mut tries = registry::Tries::default();
        loop {
            let steps = docker.create_image(Some(options.clone()), None, login.clone());
            let result = steps.try_for_each(async |_| Ok(())).await;
            match &result {
                Err(error) if tries.again(Some(image), &message(error)).await => {}
                _ => break result,
            }
        }
    };
    let Ok(result) = tokio::time::timeout(registry::LONGEST_DOWNLOAD, progress).await else {
        return Err(refused(image, "could not be downloaded within 30 minutes."));
    };
    let Err(error) = result else { return Ok(()) };
    let reason = hidden.hide(&message(&error));
    if status(&error) == Some(400) {
        return Err(refused(image, "is not a valid name. It looks like postgres:17."));
    }
    if registry::is_limit(&reason) {
        tracing::warn!("{image} could not be downloaded: {reason}");
        return Err(registry::limited(image, has_login));
    }
    if registry::is_for_others(&reason) {
        let platform = platform_of(docker).await.unwrap_or_default();
        return Err(registry::for_others(image, platform.as_deref()));
    }
    // Docker 28 says the last one when a private registry of one's own gets no login.
    let unknown = ["not found", "pull access denied", "no basic auth credentials"]
        .iter()
        .any(|text| reason.contains(text));
    if status(&error) == Some(404) || unknown {
        return Err(refused(
            image,
            "was not found. Check its name and version. A private image needs a connection to its \
             registry.",
        ));
    }
    tracing::warn!("{image} could not be downloaded: {reason}");
    Err(Error::conflict(format!("The image {image} could not be downloaded: {reason}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_folder_of_docker_is_measured_from_inside() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(seen(Some(folder.path())), folder.path());
        assert_eq!(seen(Some(&folder.path().join("hidden"))), Path::new("/"));
        assert_eq!(seen(None), Path::new("/"));
    }

    #[test]
    fn a_taken_port_is_found_in_what_docker_says() {
        let ports =
            [80, 8080, 5432].map(|server| Port { container: 80, server, ..Port::default() });
        for reason in [
            "Bind for 0.0.0.0:5432 failed: port is already allocated",
            "Bind for :::5432 failed: port is already allocated",
            "Bind for [::]:5432 failed: port is already allocated",
            "failed to listen on TCP socket: listen tcp4 0.0.0.0:5432: bind: address already in use",
            "failed to bind host port 0.0.0.0:5432/tcp: address already in use",
            "Bind for 127.0.0.1:5432 failed: port is already allocated",
            "failed to bind host port 127.0.0.1:5432/tcp: address already in use",
            "failed to bind host port for 0.0.0.0:5432:10.211.0.3:8080/tcp: address already in use",
            "failed to bind host port for [::]:5432:[fd00::3]:8080/tcp: address already in use",
        ] {
            let found = taken_port(reason, &ports).map(|port| port.server);
            assert_eq!(found, Some(5432), "{reason}");
        }
        for address in ["100.64.0.7", "fd7a::7"] {
            let address: IpAddr = address.parse().unwrap();
            let ports = [Port { server: 5432, address: Some(address), ..Port::default() }];
            let said = |why: &str| {
                format!("failed to bind host port {}5432/tcp: {why}", before_port(address))
            };
            let taken = said("address already in use");
            assert_eq!(taken_port(&taken, &ports), Some(&ports[0]));
            assert_eq!(missing_address(&taken, &ports), None);
            let missing = said("cannot assign requested address");
            assert_eq!(taken_port(&missing, &ports), None);
            assert_eq!(missing_address(&missing, &ports), Some(address));
        }
        for reason in [
            "Bind for 0.0.0.0:15432 failed: port is already allocated",
            "failed to bind host port for 0.0.0.0:1:10.211.0.3:8080/tcp: address already in use",
            "0.0.0.0:5432 is not allowed",
        ] {
            assert!(taken_port(reason, &ports).is_none(), "{reason}");
        }
    }

    #[test]
    fn nvidias_runtime_is_never_used_by_default() {
        for name in ["nvidia", "nvidia-cdi", "nvidia-legacy"] {
            assert_eq!(runtime(Some(name)).as_deref(), Some("runc"));
        }
        for other in [None, Some("runc"), Some("runsc")] {
            assert_eq!(runtime(other), None);
        }
    }

    #[test]
    fn docker_gets_the_whole_time_to_stop() {
        let mut spec = ContainerSpec::default();
        spec.extras.stop_seconds = Some(600);
        let body = body(&spec, String::new(), HashMap::new(), None);
        assert_eq!(body.stop_timeout, Some(600));
    }

    #[test]
    fn an_app_cannot_name_other_cards_than_its_own() {
        let mut spec = ContainerSpec::default();
        spec.env.insert("NVIDIA_VISIBLE_DEVICES".into(), "all".into());
        spec.env.insert("MODEL".into(), "small".into());
        spec.extras.gpus = vec!["GPU-18a3e86f-4c0e-cd9f-59c3-55488c4b0c24".into()];
        let body = body(&spec, "net".into(), HashMap::new(), None);
        assert_eq!(body.env.unwrap(), ["MODEL=small"]);
        let asked = body.host_config.unwrap().device_requests.unwrap();
        assert_eq!(asked[0].device_ids, Some(spec.extras.gpus));
    }
}
