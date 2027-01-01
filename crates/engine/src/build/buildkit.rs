//! The BuildKit container: starting it for a build, running `buildctl` inside it, and putting it
//! to sleep afterwards.
//!
//! `buildctl` runs inside the container instead of beside `engine`. So BuildKit needs no socket or
//! port that anything else could reach, and both are always the same version.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, anyhow};
use bollard::{
    Docker, body_full, body_try_stream,
    container::LogOutput,
    errors::Error as DockerError,
    exec::{StartExecOptions, StartExecResults},
    models::{
        ContainerCreateBody, ContainerInspectResponse, ContainerUpdateBody, ExecConfig, HostConfig,
        RestartPolicy, RestartPolicyNameEnum,
    },
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder,
        DownloadFromContainerOptionsBuilder, EventsOptionsBuilder, InspectImageOptions,
        ListVolumesOptionsBuilder, LogsOptionsBuilder, RemoveContainerOptionsBuilder,
        RemoveVolumeOptions, StopContainerOptionsBuilder, UploadToContainerOptionsBuilder,
    },
};
use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt};
use podnest_core::{Error, OrInternal, Result, Stream, new_id};
use podnest_integrations::registries::registry_of;
use tokio::sync::{Mutex, mpsc};
use tokio_util::io::{ReaderStream, StreamReader, SyncIoBridge};

use super::{
    Access, BuildRequest, Built, LIMIT, Method, Recipe, access, dockerfile, failed,
    output::{BuildLog, Lines, Progress, port_of_image},
    private, source,
};
use crate::{
    host::{BoxRead, Host, RESERVED_BYTES, only, registry},
    network,
};

/// Version 0.35.2.
pub const IMAGE: &str =
    "moby/buildkit:v0.35.2@sha256:806a47f64ca083ba5729962932a9a5221cce2caf09948e20e671161835091f0c";
/// How much cache is kept, how much disk stays free, and the most the cache may take, in MB.
const CACHE: &str = "2000,5000,20000";
/// Enough to delete the cache.
const CLEAR_MEMORY_MB: u64 = 512;
const LOOK_AT_DISK: Duration = Duration::from_secs(3);
/// Less than a build needs to begin, because the image takes some of that.
const KEEP_FREE: u64 = RESERVED_BYTES / 2;
/// When to try again if a builder could not be stopped.
const SLEEP_AGAIN: Duration = Duration::from_secs(60);
const MB: i64 = 1024 * 1024;
/// The most that a build may answer with, where it gives files instead of an image.
const LARGEST_ANSWER: usize = 16 * 1024 * 1024;
/// How many lines at the end of a failed build are searched for the reason.
const LAST_LINES: usize = 200;
const LONGEST_REASON: usize = 4 * 1024;

/// A Dockerfile can name an image that reads it instead of BuildKit. Such a reader may use the cache
/// folders of every app, so only the official one works.
const READER: &str = "docker.io/docker/dockerfile";
/// Says what a build with a login may fetch.
const POLICY: &str = "policy.json";
/// Holds one file for each build with a login until its image is deleted, with the image's name. It
/// is beside the cache, because it must live as long.
const PRIVATE: &str = "/var/lib/buildkit/podnest-private";
/// Which settings the container was made with.
const SETTINGS: &str = "dev.podnest.settings";
/// Prints a secret that lives as long as the cache, and makes it first if there is none.
const KEY: &str = "cd /var/lib/buildkit
    [ -s podnest-key ] || {
        head -c 32 /dev/urandom | sha256sum | cut -c 1-64 > podnest-key.new
        mv podnest-key.new podnest-key
    }
    cat podnest-key";

/// Prints which cache folders an app uses: nothing, or a word that is new since its last build
/// without a cache. It lives as long as the cache. $0 is the app's cache name.
const FRESH: &str = "cd /var/lib/buildkit
    if [ \"$1\" = yes ]; then
        mkdir -p podnest-fresh
        head -c 32 /dev/urandom | sha256sum | cut -c 1-64 > \"podnest-fresh/$0\"
    fi
    if [ -s \"podnest-fresh/$0\" ]; then cat \"podnest-fresh/$0\"; fi";

#[derive(Clone)]
pub struct BuildKit(Arc<Inner>);

struct Inner {
    docker: Docker,
    /// Whether it is on another server. Its Docker may belong to a team, so nothing it says is
    /// taken as it is.
    away: bool,
    name: String,
    idle: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The running builds and their memory limits.
    builds: HashMap<String, i64>,
    /// Whether the container was started by this program, and not by one that crashed.
    ours: bool,
    /// Goes up with every build, so that an old sleep timer knows it is too late.
    round: u64,
}

impl BuildKit {
    pub fn new(name: &str, idle: Duration) -> Result<Self> {
        Ok(Self::with(Docker::connect_with_defaults().internal()?, false, name, idle))
    }

    /// The one in the Docker of another server.
    pub fn away(docker: Docker, name: &str, idle: Duration) -> Self {
        Self::with(docker, true, name, idle)
    }

    fn with(docker: Docker, away: bool, name: &str, idle: Duration) -> Self {
        Self(Arc::new(Inner {
            // The time is for one answer of Docker, and a big app takes a while to send.
            docker: docker.with_timeout(Duration::from_secs(15 * 60)),
            away,
            name: name.into(),
            idle,
            state: Mutex::default(),
        }))
    }

    pub async fn stop_leftovers(&self) -> Result<()> {
        let state = self.0.state.lock().await;
        if state.builds.is_empty() && !state.ours {
            self.0.stop().await?;
            self.0.delete_one_builds().await?;
        }
        Ok(())
    }

    /// Another builder that lives for one build. What it downloads with a login is never in a cache
    /// that somebody else's build can use.
    pub fn for_one_build(&self) -> OneBuild {
        let name = format!("{}{}", one_builds(&self.0.name), new_id("one"));
        OneBuild(Some(Self::with(self.0.docker.clone(), self.0.away, &name, self.0.idle)))
    }

    pub async fn clear_cache(&self, railpack: &str) -> Result<()> {
        // Nothing was ever built, so there is no cache, and no reason to download BuildKit.
        if self.0.inspect().await?.is_none() {
            return Ok(());
        }
        // It counts as a build, so BuildKit stays awake for it and sleeps afterwards.
        let work = self.work();
        let result = async {
            work.start(CLEAR_MEMORY_MB, railpack).await?;
            let (code, text) = self.0.run(&["buildctl", "prune", "--all"]).await?;
            match code {
                Some(0) => Ok(()),
                _ => Err(anyhow!("the build cache could not be deleted: {text}").into()),
            }
        }
        .await;
        work.finish().await;
        result
    }

    /// A place for one build. Nothing is started yet.
    pub fn work(&self) -> Work {
        Work { kit: self.clone(), id: new_id("build"), finished: false }
    }
}

/// A builder for one build. Dropping it deletes it with all it has, also when the program was not
/// able to call `delete`.
pub struct OneBuild(Option<BuildKit>);

impl OneBuild {
    pub fn work(&self) -> Option<Work> {
        self.0.as_ref().map(BuildKit::work)
    }

    pub async fn delete(mut self) {
        if let Some(kit) = self.0.take() {
            kit.0.delete().await;
        }
    }
}

impl Drop for OneBuild {
    fn drop(&mut self) {
        if let (Some(kit), Ok(runtime)) = (self.0.take(), tokio::runtime::Handle::try_current()) {
            runtime.spawn(async move { kit.0.delete().await });
        }
    }
}

/// How the names of all such builders start. The "_" that follows is in no database's name.
fn one_builds(shared: &str) -> String {
    format!("{shared}-for-")
}

/// One build inside BuildKit. Dropping it ends the build and cleans up, also when the program was
/// not able to call `finish`.
pub struct Work {
    kit: BuildKit,
    id: String,
    finished: bool,
}

impl Drop for Work {
    fn drop(&mut self) {
        if let (false, Ok(runtime)) = (self.finished, tokio::runtime::Handle::try_current()) {
            let (inner, id) = (self.kit.0.clone(), self.id.clone());
            runtime.spawn(async move { inner.finish(&id).await });
        }
    }
}

impl Work {
    pub async fn finish(mut self) {
        self.kit.0.clone().finish(&self.id).await;
        self.finished = true;
    }

    pub fn container(&self) -> &str {
        &self.kit.0.name
    }

    /// Wakes BuildKit and gives it the memory for this build. `railpack` is the image that may read
    /// Railpack's plans. Returns a secret that `cache_name` needs.
    pub async fn start(&self, memory_mb: u64, railpack: &str) -> Result<String> {
        let inner = &self.kit.0;
        let mut state = inner.state.lock().await;
        if state.builds.is_empty() && !state.ours {
            inner.stop().await?;
        }
        let memory = i64::try_from(memory_mb).unwrap_or(i64::MAX / MB).saturating_mul(MB);
        state.builds.insert(self.id.clone(), memory);
        state.round += 1;
        state.ours = true;
        // Only ever raised while builds run, because taking memory away could kill one.
        let total = state.builds.values().fold(0_i64, |sum, memory| sum.saturating_add(*memory));
        inner.wake(total, state.builds.len() == 1, &settings(railpack)).await?;
        match inner.run(&["sh", "-c", KEY]).await? {
            (Some(0), key) if key.len() == 64 => Ok(key),
            (_, text) => Err(anyhow!("the key of the build cache: {text}").into()),
        }
    }

    /// Which cache folders the app uses now. With `renew` it gets new, empty ones.
    pub async fn fresh(&self, app: &str, renew: bool) -> Result<String> {
        let renew = if renew { "yes" } else { "no" };
        match self.kit.0.run(&["sh", "-c", FRESH, app, renew]).await? {
            (Some(0), word) => Ok(word),
            (_, text) => Err(anyhow!("the cache folders of an app: {text}").into()),
        }
    }

    /// Runs `buildctl build` and hands the image to the host while it is written.
    pub async fn solve(
        &self,
        host: &dyn Host,
        req: &BuildRequest,
        recipe: &Recipe,
        log: &BuildLog,
    ) -> Result<Built> {
        let output = format!("--output=type=docker,name={},compression=uncompressed", req.image);
        let (to_host, for_host) = mpsc::channel::<std::io::Result<Bytes>>(16);
        let (to_reader, for_reader) = mpsc::channel::<std::io::Result<Bytes>>(16);
        let follow = self.follow(req, recipe, output, vec![to_reader, to_host], log);
        let load = async {
            let mut chunks = tokio_stream(for_host).peekable();
            // A build that fails writes no image, and then there is nothing to load.
            match std::pin::Pin::new(&mut chunks).peek().await {
                Some(Ok(_)) => {
                    let mut image: BoxRead = Box::pin(StreamReader::new(chunks));
                    if self.kit.0.away {
                        image = only(image, &req.image);
                    }
                    tokio::select! {
                        loaded = host.load_image(image) => loaded.map(Some),
                        error = disk_full(host) => Err(error),
                    }
                }
                _ => Ok(None),
            }
        };
        let port = tokio::task::spawn_blocking(move || {
            port_of_image(SyncIoBridge::new(StreamReader::new(tokio_stream(for_reader))))
        });
        let (followed, image_id, port) = tokio::join!(follow, load, port);
        let size_bytes = followed?;
        let image_id = image_id?.ok_or_else(|| anyhow!("BuildKit gave no image"))?;
        Ok(Built { image_id, port: port.internal()?.internal()?, size_bytes })
    }

    /// Runs `buildctl build` for a recipe that ends in a few small files, and returns them.
    pub async fn files(
        &self,
        req: &BuildRequest,
        recipe: &Recipe,
        log: &BuildLog,
    ) -> Result<BTreeMap<String, Vec<u8>>> {
        let (to, mut from) = mpsc::channel::<std::io::Result<Bytes>>(16);
        let collect = async {
            let mut tar = vec![];
            while let Some(Ok(chunk)) = from.recv().await {
                // The rest is still read, so that the build can end.
                if tar.len() <= LARGEST_ANSWER {
                    tar.extend_from_slice(&chunk);
                }
            }
            tar
        };
        let output = "--output=type=tar".to_owned();
        let (followed, tar) =
            tokio::join!(self.follow(req, recipe, output, vec![to], log), collect);
        followed?;
        if tar.len() > LARGEST_ANSWER {
            return Err(anyhow!("the build answered with too much").into());
        }
        source::unpack_all(&tar)
    }

    /// Runs `buildctl build`, sends what it writes to everyone in `to`, and its log to `log`.
    /// Returns how much it wrote, or why it failed.
    async fn follow(
        &self,
        req: &BuildRequest,
        recipe: &Recipe,
        output: String,
        to: Vec<mpsc::Sender<std::io::Result<Bytes>>>,
        log: &BuildLog,
    ) -> Result<u64> {
        let inner = &self.kit.0;
        let began = now_seconds();
        inner.upload(&inner.name, "/", &format!("work/{}", self.id), req.app(), recipe).await?;

        let mut env = vec![];
        let mut command: Vec<String> = [
            "sh",
            "-c",
            // The number is how `finish` finds it. If the folder is gone already, nothing starts.
            "cd \"$0\" && echo $$ > pid && exec buildctl build \"$@\"",
        ]
        .map(String::from)
        .into();
        command.push(format!("/work/{}", self.id));
        command.push("--progress=rawjson".into());
        command.push(output);
        for (index, (name, value)) in req.env.iter().enumerate() {
            // Under names of our own, so that a value called PATH cannot change `buildctl` itself.
            env.push(format!("PODNEST_VALUE_{index}={}", value.expose()));
            command.push(format!("--secret=id={name},env=PODNEST_VALUE_{index}"));
        }
        if let Some(access) = &req.login {
            env.push(access::login_file([&access.login]));
            let policy = format!("work/{}/{POLICY}", self.id);
            inner.put(&inner.name, &policy, &access.policy()).await?;
            let note = format!("{}/{}", PRIVATE.trim_start_matches('/'), self.id);
            inner.put(&inner.name, &note, access.name().as_bytes()).await?;
            command.push(format!("--source-policy-file={POLICY}"));
        } else if !req.bases.is_empty() {
            env.push(access::login_file(req.bases.iter().map(|base| &base.login)));
            let policy = format!("work/{}/{POLICY}", self.id);
            inner.put(&inner.name, &policy, &access::policy_for(&req.bases)).await?;
            command.push(format!("--source-policy-file={POLICY}"));
        }
        command.extend(recipe.args.iter().cloned());
        if req.no_cache {
            command.push("--no-cache".into());
        }

        let mut tries = registry::Tries::default();
        let (code, error, last) = loop {
            let (exec, mut output) = inner.exec(command.clone(), env.clone()).await?;
            let mut progress = Progress::new(log);
            let mut lines = Lines::default();
            let mut size = 0;
            let mut last = VecDeque::new();
            while let Some(chunk) = output.next().await {
                match chunk.internal()? {
                    LogOutput::StdOut { message } => {
                        size += message.len() as u64;
                        for to in &to {
                            // They may have stopped reading. They report that by themselves.
                            to.send(Ok(message.clone())).await.ok();
                        }
                    }
                    LogOutput::StdErr { message } => {
                        for line in lines.push(&message) {
                            for (source, stream, text) in progress.read(&line) {
                                log.line(&source, stream, &text).await;
                                last.push_back(text);
                            }
                            last.drain(..last.len().saturating_sub(LAST_LINES));
                        }
                    }
                    _ => {}
                }
            }
            if let Some(line) = lines.rest() {
                progress.read(&line);
            }
            for (source, stream, text) in progress.finish() {
                log.line(&source, stream, &text).await;
                last.push_back(text);
            }
            let code = inner.exit_code(&exec).await?;
            if code == Some(0) {
                return Ok(size);
            }
            // Nothing was sent yet, so the build can begin again. What it did is in the cache.
            let error = progress.error.unwrap_or_default();
            if size == 0 && code.is_some() && tries.again(registry::image_in(&error), &error).await
            {
                log.say("A registry was busy, so the build tries again").await;
                continue;
            }
            break (code, error, last);
        };
        for to in &to {
            // Without this, the host would take half an image for a whole one.
            to.send(Err(std::io::Error::other("the build failed"))).await.ok();
        }
        Err(inner.explain(began, code, error, last, req, log).await)
    }

    /// Runs one command on the app's files in a container that can do nothing else, and returns
    /// one file it wrote. `None` means that the command failed.
    ///
    /// The files may come from anyone who can push, so nothing looks at them inside `engine`.
    pub async fn run_apart(
        &self,
        image: &str,
        command: Vec<String>,
        env: Vec<String>,
        context: &Path,
        result: &str,
        log: &BuildLog,
    ) -> Result<Option<Vec<u8>>> {
        let inner = &self.kit.0;
        let docker = &inner.docker;
        let name = apart(&self.id);
        inner.pull(image).await?;
        let body = ContainerCreateBody {
            image: Some(image.into()),
            entrypoint: Some(vec![]),
            cmd: Some(command),
            env: Some(env),
            labels: Some(labels("prepare")),
            host_config: Some(HostConfig {
                memory: Some(512 * MB),
                memory_swap: Some(512 * MB),
                pids_limit: Some(256),
                cap_drop: Some(vec!["ALL".into()]),
                security_opt: Some(vec!["no-new-privileges".into()]),
                network_mode: Some(network::BUILDS.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let options = CreateContainerOptionsBuilder::default().name(&name).build();
        docker.create_container(Some(options), body).await.internal()?;
        inner.trust_our_certificates(&name).await?;
        let recipe = Recipe {
            context: context.to_owned(),
            extra: vec![],
            args: vec![],
            asks_for_secrets: false,
        };
        inner.upload(&name, "/", "podnest", "", &recipe).await?;
        docker.start_container(&name, None).await.internal()?;

        let options = LogsOptionsBuilder::default().follow(true).stdout(true).stderr(true).build();
        let mut logs = docker.logs(&name, Some(options));
        let mut lines = Lines::default();
        while let Some(chunk) = logs.next().await {
            for line in lines.push(&chunk.internal()?.into_bytes()) {
                log.line("railpack", Stream::Out, &line).await;
            }
        }
        if let Some(line) = lines.rest() {
            log.line("railpack", Stream::Out, &line).await;
        }
        let state = docker.inspect_container(&name, None).await.internal()?.state;
        if state.and_then(|state| state.exit_code) != Some(0) {
            return Ok(None);
        }
        let options = DownloadFromContainerOptionsBuilder::default().path(result).build();
        let mut parts = docker.download_from_container(&name, Some(options));
        let mut tar = vec![];
        while let Some(part) = parts.try_next().await.internal()? {
            tar.extend_from_slice(&part);
            if tar.len() > LARGEST_ANSWER {
                return Err(anyhow!("the plan of the build is too large").into());
            }
        }
        source::unpack_one(&tar).map(Some)
    }
}

impl Inner {
    /// Makes sure the container runs with this much memory. `alone` means no other build uses it.
    async fn wake(&self, memory: i64, alone: bool, settings: &str) -> Result<()> {
        network::ensure_builds(&self.docker).await?;
        let mut found = self.inspect().await?;
        if alone && found.as_ref().is_some_and(|found| !is_current(found, settings)) {
            // Podnest was updated. The cache is in the volume and stays.
            self.remove(&self.name).await?;
            found = None;
        }
        if found.is_none() {
            self.create(memory, settings).await?;
        }
        // Swap would let one build slow down the whole server.
        let limits = ContainerUpdateBody {
            memory: Some(memory),
            memory_swap: Some(memory),
            ..Default::default()
        };
        self.docker.update_container(&self.name, limits).await.internal()?;
        if !found.as_ref().is_some_and(is_running) {
            let started = self.begin(settings).await;
            // Its network was made again while it slept, such as after `docker network prune`.
            if started.is_err() && alone {
                self.remove(&self.name).await?;
                self.create(memory, settings).await?;
                self.begin(settings).await?;
            } else {
                started?;
            }
        }
        let ready = ["timeout", "60", "buildctl", "--wait", "debug", "workers"];
        let (code, text) = self.run(&ready).await?;
        if code != Some(0) {
            return Err(anyhow!("BuildKit did not start: {text}").into());
        }
        if alone {
            // Left behind by a crash.
            self.run(&["rm", "-rf", "/work"]).await?;
            for (id, name) in self.notes().await? {
                self.forget(&id, &name, 20).await?;
            }
        }
        Ok(())
    }

    async fn create(&self, memory: i64, settings: &str) -> Result<()> {
        self.pull(IMAGE).await?;
        let mut all_labels = labels("buildkit");
        all_labels.insert(SETTINGS.into(), settings.into());
        let body = ContainerCreateBody {
            image: Some(IMAGE.into()),
            cmd: Some(vec![
                "--oci-worker-gc".into(),
                format!("--oci-worker-gc-keepstorage={CACHE}"),
            ]),
            labels: Some(all_labels),
            host_config: Some(HostConfig {
                network_mode: Some(network::BUILDS.into()),
                // BuildKit makes containers itself. It gets neither the Docker socket nor a folder
                // of the server.
                privileged: Some(true),
                cgroupns_mode: Some(bollard::models::HostConfigCgroupnsModeEnum::PRIVATE),
                binds: Some(vec![format!("{}:/var/lib/buildkit", self.name)]),
                memory: Some(memory),
                memory_swap: Some(memory),
                // When the server is busy, live sites go first.
                cpu_shares: Some(256),
                oom_score_adj: Some(500),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::NO),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let volume = bollard::models::VolumeCreateRequest {
            name: Some(self.name.clone()),
            labels: Some(labels("buildkit")),
            ..Default::default()
        };
        self.docker.create_volume(volume).await.internal()?;
        let options = CreateContainerOptionsBuilder::default().name(&self.name).build();
        self.docker.create_container(Some(options), body).await.internal()?;
        Ok(())
    }

    /// Starts the container. BuildKit without its settings would let every reader in, so they are
    /// written each time: `engine` may have stopped right after making the container.
    async fn begin(&self, settings: &str) -> Result<()> {
        self.put(&self.name, "etc/buildkit/buildkitd.toml", settings.as_bytes()).await?;
        self.trust_our_certificates(&self.name).await?;
        self.docker.start_container(&self.name, None).await.internal()?;
        Ok(())
    }

    /// Companies with their own certificates set `SSL_CERT_FILE` for `engine`. Builds pull images
    /// through the same network, so they need them too.
    async fn trust_our_certificates(&self, container: &str) -> Result<()> {
        let Some(path) = std::env::var_os("SSL_CERT_FILE").filter(|path| !path.is_empty()) else {
            return Ok(());
        };
        let bytes = std::fs::read(&path).with_context(|| format!("SSL_CERT_FILE {path:?}"))?;
        self.put(container, "etc/ssl/certs/ca-certificates.crt", &bytes).await
    }

    /// Writes one file into a container.
    async fn put(&self, container: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let mut tar = tar::Builder::new(vec![]);
        let mut file = tar::Header::new_gnu();
        file.set_mode(0o644);
        file.set_size(bytes.len() as u64);
        tar.append_data(&mut file, path, bytes)?;
        let options = UploadToContainerOptionsBuilder::default().path("/").build();
        let body = body_full(tar.into_inner()?.into());
        self.docker.upload_to_container(container, Some(options), body).await.internal()
    }

    async fn pull(&self, image: &str) -> Result<()> {
        match self.docker.inspect_image(image, None::<InspectImageOptions>).await {
            Ok(_) => return Ok(()),
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(error).internal(),
        }
        let options = CreateImageOptionsBuilder::default().from_image(image).build();
        let mut tries = registry::Tries::default();
        loop {
            let pull = self.docker.create_image(Some(options.clone()), None, None);
            match pull.try_for_each(async |_| Ok(())).await {
                Err(error) if tries.again(Some(image), &error.to_string()).await => {}
                done => return Ok(done.with_context(|| format!("could not download {image}"))?),
            }
        }
    }

    /// Packs the files and sends them without keeping them all in memory.
    async fn upload(
        &self,
        container: &str,
        to: &str,
        prefix: &str,
        app: &str,
        recipe: &Recipe,
    ) -> Result<()> {
        let (write, read) = tokio::io::duplex(256 * 1024);
        let (prefix, app) = (prefix.to_owned(), app.to_owned());
        let context = recipe.context.clone();
        let extra = recipe.extra.clone();
        let write = SyncIoBridge::new(write);
        let pack = tokio::task::spawn_blocking(move || {
            source::pack(write, &prefix, &app, &context, &extra)
        });
        let options = UploadToContainerOptionsBuilder::default().path(to).build();
        let body = body_try_stream(ReaderStream::with_capacity(read, 64 * 1024));
        let sent = self.docker.upload_to_container(container, Some(options), body).await;
        // If packing failed, that is the real reason.
        pack.await.internal()?.context("could not read the source code")?;
        sent.internal()
    }

    async fn exec(
        &self,
        command: Vec<String>,
        env: Vec<String>,
    ) -> Result<(
        String,
        std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<LogOutput, DockerError>> + Send>>,
    )> {
        let config = ExecConfig {
            cmd: Some(command),
            env: Some(env),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            ..Default::default()
        };
        let exec = self.docker.create_exec(&self.name, config).await.internal()?.id;
        let options = StartExecOptions { output_capacity: Some(256 * 1024), ..Default::default() };
        match self.docker.start_exec(&exec, Some(options)).await.internal()? {
            StartExecResults::Attached { output, .. } => Ok((exec, output)),
            StartExecResults::Detached => Err(anyhow!("Docker did not attach").into()),
        }
    }

    /// Runs a small command and returns everything it wrote.
    async fn run(&self, command: &[&str]) -> Result<(Option<i64>, String)> {
        let command = command.iter().map(|part| part.to_string()).collect();
        let (exec, mut output) = self.exec(command, vec![]).await?;
        let mut text = vec![];
        while let Some(chunk) = output.next().await {
            text.extend_from_slice(&chunk.internal()?.into_bytes());
            if text.len() > LARGEST_ANSWER {
                return Err(anyhow!("a command of the builder answered with too much").into());
            }
        }
        Ok((self.exit_code(&exec).await?, String::from_utf8_lossy(&text).trim().to_owned()))
    }

    /// `None` when the container went away under it.
    async fn exit_code(&self, exec: &str) -> Result<Option<i64>> {
        for _ in 0..50 {
            match self.docker.inspect_exec(exec).await {
                Ok(state) if state.running != Some(true) => return Ok(state.exit_code),
                Ok(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                Err(error) if is_missing(&error) => return Ok(None),
                Err(error) => return Err(error).internal(),
            }
        }
        Ok(None)
    }

    async fn explain(
        &self,
        began: u64,
        code: Option<i64>,
        error: String,
        mut last: VecDeque<String>,
        req: &BuildRequest,
        log: &BuildLog,
    ) -> Error {
        if self.ran_out_of_memory(began).await {
            return failed(format!(
                "The build needed more memory than its limit of {} MB. Raise \
                 \"Memory for a build\" in the settings of the server, or build on a build server \
                 or on GitHub.",
                req.memory_mb
            ));
        }
        if error.contains("is not an allowed gateway source") {
            return failed(
                "The \"# syntax\" line at the start of the Dockerfile names another image than \
                 docker/dockerfile. Such an image could read the build caches of other apps, so \
                 Podnest does not run it. Remove the line, or write \
                 \"# syntax=docker/dockerfile:1\".",
            );
        }
        if !req.bases.is_empty() && error.contains("denied by policy") {
            let image = error.split("docker-image://").nth(1).unwrap_or_default();
            let image = image.split(['@', '"', '\\']).next().unwrap_or_default();
            return failed(format!(
                "The Dockerfile uses {}, which is not one of the private base images in the settings. \
                 Because one of those is in the same registry, the build gets no others from \
                 there. Add it to that list.",
                if image.is_empty() { "an image" } else { image }
            ));
        }
        if req.login.is_some() && error.contains("denied by policy") {
            return failed(
                "It has ONBUILD lines that take files from somewhere else. With the login of a \
                 connection, Podnest downloads only the image itself.",
            );
        }
        if registry::is_limit(&error) {
            return limited(registry::image_in(&error).map(|image| log.hide(image)), req);
        }
        if let Some(address) = private::unreachable(last.make_contiguous(), &error).await {
            return failed(format!(
                "The build could not reach {}, because it is in a private network or on this \
                 server. Builds never reach those, because the builder is shared by all teams. \
                 Use an address on the internet.",
                log.hide(&address)
            ));
        }
        let error = log.short(&error, LONGEST_REASON);
        let error = ["error: ", "failed to solve: "]
            .iter()
            .fold(error.as_str(), |error, start| error.strip_prefix(start).unwrap_or(error));
        match (code, error) {
            (Some(_), "") => failed("The build failed. The build log says why."),
            (Some(_), error) => failed(format!("The build failed: {error}")),
            (None, _) => failed("The build was cut off, because BuildKit stopped."),
        }
    }

    /// Whether Linux killed something in the container for its memory since `began`.
    async fn ran_out_of_memory(&self, began: u64) -> bool {
        let filters =
            HashMap::from([("container", vec![self.name.as_str()]), ("event", vec!["oom"])]);
        let options = EventsOptionsBuilder::default()
            .since(&began.to_string())
            // With an end, Docker sends what it remembers and closes.
            .until(&(now_seconds() + 1).to_string())
            .filters(&filters)
            .build();
        let mut events = self.docker.events(Some(options));
        matches!(events.next().await, Some(Ok(_)))
    }

    async fn finish(self: Arc<Self>, id: &str) {
        let mut state = self.state.lock().await;
        self.remove(&apart(id)).await.unwrap_or_else(|error| tracing::warn!(%error, "prepare"));
        let Some(_) = state.builds.remove(id) else { return };
        // `buildctl` ends its build when it is asked to stop. After three seconds it is killed,
        // and BuildKit then ends the build because the connection is gone.
        let clean = "cd /work/$0 2>/dev/null || exit 0
            if pid=$(cat pid 2>/dev/null) && kill $pid 2>/dev/null; then
                for _ in $(seq 30); do kill -0 $pid 2>/dev/null || break; sleep 0.1; done
                kill -9 $pid 2>/dev/null
            fi
            rm -rf /work/$0";
        let cleaned = async {
            // New builds wait for this one, so they do not find its image.
            self.run(&["sh", "-c", clean, id]).await?;
            for (of, name) in self.notes().await? {
                if of == id {
                    self.forget(&of, &name, 20).await?;
                } else if !state.builds.contains_key(&of) {
                    // Left over from before. On a busy server the builder never starts anew.
                    self.forget(&of, &name, 2).await?;
                }
            }
            Ok::<_, Error>(())
        };
        if let Err(error) = cleaned.await {
            // The container may have died with the build. The next one that wakes it does the rest.
            tracing::debug!(%error, "could not clean up after a build");
        }
        if state.builds.is_empty() {
            let round = state.round;
            drop(state);
            let idle = self.idle;
            tokio::spawn(async move {
                tokio::time::sleep(idle).await;
                let mut inner = Some(self);
                // Another server may be away for a while. When it is not one of ours any more,
                // nobody holds its builder.
                while let Some(kit) = inner {
                    if kit.sleep(round).await {
                        return;
                    }
                    let known = Arc::downgrade(&kit);
                    drop(kit);
                    tokio::time::sleep(SLEEP_AGAIN).await;
                    inner = known.upgrade();
                }
            });
        }
    }

    /// Stops the container, unless a build has begun since `round`. `false` means try again.
    async fn sleep(&self, round: u64) -> bool {
        let mut state = self.state.lock().await;
        if state.round != round || !state.builds.is_empty() {
            return true;
        }
        match self.stop().await {
            Ok(()) => {
                state.ours = false;
                true
            }
            Err(error) => {
                tracing::warn!(%error, "BuildKit could not be put to sleep");
                false
            }
        }
    }

    /// The builds that downloaded a private image, each with its name.
    async fn notes(&self) -> Result<Vec<(String, String)>> {
        let notes = "cd \"$0\" 2>/dev/null || exit 0
            for id in *; do [ -f \"$id\" ] && echo \"$id $(cat \"$id\")\"; done; true";
        let (_, notes) = self.run(&["sh", "-c", notes, PRIVATE]).await?;
        let lines = notes.lines().filter_map(|line| line.split_once(' '));
        Ok(lines.map(|(id, name)| (id.to_owned(), name.to_owned())).collect())
    }

    /// Deletes what the builder kept of a private image. All teams share the builder, and it gives
    /// out what it has without asking the registry who may read it.
    async fn forget(&self, id: &str, name: &str, tries: usize) -> Result<()> {
        // A build that was just stopped holds on to it for a moment.
        for _ in 0..tries {
            let (code, list) = self.run(&["buildctl", "du", "--format", "{{json .}}"]).await?;
            let kept = match code {
                Some(0) => access::kept_of(&list, name).internal()?,
                _ => return Err(anyhow!("the list of the build cache: {list}").into()),
            };
            if kept.is_empty() {
                self.run(&["rm", "-f", &format!("{PRIVATE}/{id}")]).await?;
                return Ok(());
            }
            let filters: Vec<_> = kept.iter().map(|id| format!("--filter=id=={id}")).collect();
            let mut command = vec!["buildctl", "prune", "--all"];
            command.extend(filters.iter().map(String::as_str));
            self.run(&command).await?;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Another build uses it right now. The next one that ends tries again.
        tracing::warn!("a private image stays in the build cache for now");
        Ok(())
    }

    /// Stopping a missing or stopped container is fine.
    async fn stop(&self) -> Result<()> {
        let options = StopContainerOptionsBuilder::default().t(10).build();
        match self.docker.stop_container(&self.name, Some(options)).await {
            Err(error) if !is_missing(&error) => Err(error).internal(),
            _ => Ok(()),
        }
    }

    /// Deletes the container and its cache.
    async fn delete(&self) {
        // Twice, because a build that was just stopped may still have asked Docker to make it.
        for wait in [0, 5] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            if let Err(error) = self.delete_named(&self.name).await {
                tracing::warn!(%error, "a builder for one build could not be deleted yet");
            }
        }
    }

    async fn delete_named(&self, name: &str) -> Result<()> {
        self.remove(name).await?;
        match self.docker.remove_volume(name, None::<RemoveVolumeOptions>).await {
            Err(error) if !is_missing(&error) => Err(error).internal(),
            _ => Ok(()),
        }
    }

    /// Those that a crash left behind.
    async fn delete_one_builds(&self) -> Result<()> {
        let start = one_builds(&self.name);
        let filters = HashMap::from([("name", vec![start.as_str()])]);
        let options = ListVolumesOptionsBuilder::default().filters(&filters).build();
        let found = self.docker.list_volumes(Some(options)).await.internal()?.volumes;
        // The volume is made first and deleted last, so none is missed.
        for volume in found.into_iter().flatten().filter(|it| it.name.starts_with(&start)) {
            self.delete_named(&volume.name).await?;
        }
        Ok(())
    }

    async fn remove(&self, container: &str) -> Result<()> {
        let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
        match self.docker.remove_container(container, Some(options)).await {
            Err(error) if !is_missing(&error) => Err(error).internal(),
            _ => Ok(()),
        }
    }

    async fn inspect(&self) -> Result<Option<ContainerInspectResponse>> {
        match self.docker.inspect_container(&self.name, None).await {
            Ok(found) => Ok(Some(found)),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(error).internal(),
        }
    }
}

/// What goes into `buildkitd.toml`. Without the name server, BuildKit would not use Docker's own on
/// this network, but one of Google's.
fn settings(railpack: &str) -> String {
    format!(
        "[dns]\nnameservers = [\"127.0.0.11\"]\n\n\
         [frontend.\"gateway.v0\"]\nallowedRepositories = [{READER:?}, {railpack:?}]\n"
    )
}

/// Whether the container is one that this version of Podnest would make.
fn is_current(container: &ContainerInspectResponse, settings: &str) -> bool {
    let config = container.config.as_ref();
    let made_with = config.and_then(|c| c.labels.as_ref()).and_then(|l| l.get(SETTINGS));
    let network = container.host_config.as_ref().and_then(|c| c.network_mode.as_deref());
    config.and_then(|c| c.image.as_deref()) == Some(IMAGE)
        && made_with.is_some_and(|made_with| made_with == settings)
        && network == Some(network::BUILDS)
}

fn is_running(container: &ContainerInspectResponse) -> bool {
    container.state.as_ref().and_then(|state| state.running) == Some(true)
}

fn is_missing(error: &DockerError) -> bool {
    matches!(error, DockerError::DockerResponseServerError { status_code: 404, .. })
}

fn apart(id: &str) -> String {
    format!("podnest-{id}")
}

/// Marks Podnest's own helpers, so that the uninstaller removes them even when the user keeps their
/// apps. Only apps get `MANAGED`.
fn labels(part: &str) -> HashMap<String, String> {
    HashMap::from([("dev.podnest.part".into(), part.into())])
}

fn now_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Ends when the disk of the app's server is almost full. An image can be much larger there than on
/// its way.
async fn disk_full(host: &dyn Host) -> Error {
    loop {
        tokio::time::sleep(LOOK_AT_DISK).await;
        if let Ok(disk) = host.disk().await
            && disk.free_bytes < KEEP_FREE
        {
            return Error::conflict(
                "The disk of the app's server is almost full, so the new image was not loaded. \
                 Free some space and try again.",
            );
        }
    }
}

fn tokio_stream<T>(mut from: mpsc::Receiver<T>) -> impl futures_util::Stream<Item = T> + Unpin {
    futures_util::stream::poll_fn(move |context| from.poll_recv(context))
}

/// The error when a registry allows no more downloads. The builder does not always name the image.
fn limited(image: Option<String>, req: &BuildRequest) -> Error {
    let Some(image) = image else {
        return Error::invalid(
            LIMIT,
            "The registry of an image that this build needs allows no more downloads for now. Try \
             again later.",
        );
    };
    let of_registry = |base: &Access| registry_of(&base.image) == registry_of(&image);
    let error = registry::limited(&image, req.bases.iter().any(of_registry));
    // Podnest chooses the images of the other methods.
    let is_theirs = match &req.method {
        Method::Dockerfile { .. } | Method::Written { .. } => true,
        Method::Auto => req.source.join(&req.root_dir).join(dockerfile::DEFAULT).exists(),
        _ => false,
    };
    let error = if is_theirs {
        let choose = "list the image as a private base image in the settings of the build";
        registry::advise(error, &image, choose)
    } else {
        error
    };
    Error::invalid(LIMIT, error.public_message())
}
