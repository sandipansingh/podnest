//! The container of the SAML helper in `helpers/saml`. It runs only while a SAML connection is
//! switched on, so a server that does not use SAML gives it no memory.
//!
//! The helper reads answers that anyone on the internet can send. So it gets no network, no rights
//! and one folder that holds nothing but its own socket, not the one with engine's socket.

use std::{
    collections::HashMap,
    fs::Permissions,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, anyhow};
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{
        ContainerCreateBody, ContainerInspectResponse, HostConfig, HostConfigLogConfig, Mount,
        MountType, RestartPolicy, RestartPolicyNameEnum,
    },
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectImageOptions,
        LogsOptionsBuilder, RemoveContainerOptionsBuilder,
    },
};
use futures_util::StreamExt;
use podnest_core::{Config, Error, OrInternal, Result};
use podnest_db::{
    Db,
    entities::sso_connections::{Column, Entity},
    kinds::SsoKind,
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use tokio::{
    net::UnixStream,
    sync::{Mutex, OnceCell},
    time::{Instant, sleep},
};

/// The container's name on a real install.
pub const NAME: &str = "podnest-saml";
/// Marks Podnest's own helpers. The uninstaller finds them by it, and repair leaves them alone.
const PART: &str = "dev.podnest.part";
const MB: i64 = 1024 * 1024;
/// It uses about 25 MB. The rest is room for large answers.
const MEMORY: i64 = 128 * MB;
/// A user without a name on any system. Its group is the one of engine.
const USER: u32 = 65532;
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// Docker restarts it after a crash. This finds what Docker cannot repair.
const CHECK_EVERY: Duration = Duration::from_secs(60);
/// Docker or the internet may be back by then.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Where the helper listens. Only `web` talks to it.
pub fn socket(config: &Config) -> PathBuf {
    config.engine_socket.with_file_name("saml").join("saml.sock")
}

/// The image that belongs to this version. `PODNEST_SAML_IMAGE` replaces it, for servers that must
/// use a mirror.
pub fn image() -> String {
    let own = std::env::var("PODNEST_SAML_IMAGE").ok().filter(|image| !image.is_empty());
    own.unwrap_or_else(|| {
        format!("ghcr.io/sandipansingh/podnest-saml:{}", env!("CARGO_PKG_VERSION"))
    })
}

#[derive(Clone)]
pub struct Helper(Arc<Inner>);

struct Inner {
    /// Connected on first use, because Docker may start after engine.
    docker: OnceCell<Docker>,
    name: String,
    image: String,
    socket: PathBuf,
    last: Arc<Mutex<Option<Last>>>,
}

/// The last look at Docker.
struct Last {
    wanted: bool,
    worked: bool,
    at: Instant,
}

impl Helper {
    /// Does not connect to Docker yet, so it works while Docker is stopped.
    pub fn new(name: &str, image: &str, config: &Config) -> Self {
        Self(Arc::new(Inner {
            docker: OnceCell::new(),
            name: name.into(),
            image: image.into(),
            socket: socket(config),
            last: Arc::default(),
        }))
    }

    /// Call this with every look for jobs. It returns at once and works in the background. Docker
    /// is asked only when a connection was switched on or off, and once a minute.
    pub fn look(&self, db: &Db) {
        // Still busy with the last look.
        let Ok(mut last) = self.0.last.clone().try_lock_owned() else { return };
        let (helper, db) = (self.clone(), db.clone());
        tokio::spawn(async move {
            let wanted = match is_wanted(&db).await {
                Ok(wanted) => wanted,
                Err(error) => return tracing::error!("could not look for SAML: {error}"),
            };
            if last.as_ref().is_some_and(|last| last.is_enough_for(wanted)) {
                return;
            }
            let result = helper.set(wanted).await;
            if let Err(error) = &result {
                tracing::error!("the SAML helper needs attention: {error:?}");
            }
            *last = Some(Last { wanted, worked: result.is_ok(), at: Instant::now() });
        });
    }

    /// Starts or stops the helper, whichever the database asks for, and waits for it.
    pub async fn keep(&self, db: &Db) -> Result<()> {
        self.set(is_wanted(db).await?).await
    }

    async fn set(&self, wanted: bool) -> Result<()> {
        if wanted { self.start().await } else { self.stop().await }
    }

    /// Returns when the helper answers. One that runs already is left alone, unless it belongs to
    /// another version of Podnest.
    pub async fn start(&self) -> Result<()> {
        let helper = &self.0;
        if let Some(found) = helper.inspect().await? {
            if !is_ours(&found) {
                return Err(Error::conflict(format!(
                    "A container named {} already exists on this server and is not Podnest's SAML \
                     helper.",
                    helper.name
                )));
            }
            if helper.is_good(&found) {
                return Ok(());
            }
            helper.remove().await?;
        }
        helper.pull().await?;
        helper.make_folder().await?;
        let started = helper.create_and_wait().await;
        if started.is_err() {
            helper.remove().await?;
        }
        started
    }

    /// Stopping one that does not run is fine.
    pub async fn stop(&self) -> Result<()> {
        match self.0.inspect().await? {
            Some(found) if is_ours(&found) => self.0.remove().await,
            _ => Ok(()),
        }
    }
}

impl Last {
    fn is_enough_for(&self, wanted: bool) -> bool {
        let good_for = if self.worked { CHECK_EVERY } else { RETRY_AFTER };
        self.wanted == wanted && self.at.elapsed() < good_for
    }
}

impl Inner {
    async fn docker(&self) -> Result<&Docker> {
        let connect = async || {
            let docker = Docker::connect_with_defaults().internal()?;
            Ok(docker.with_timeout(Duration::from_secs(5 * 60)))
        };
        self.docker.get_or_try_init(connect).await
    }

    async fn inspect(&self) -> Result<Option<ContainerInspectResponse>> {
        match self.docker().await?.inspect_container(&self.name, None).await {
            Ok(found) => Ok(Some(found)),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(error).internal(),
        }
    }

    fn is_good(&self, found: &ContainerInspectResponse) -> bool {
        let image = found.config.as_ref().and_then(|config| config.image.as_ref());
        is_running(found) && image == Some(&self.image)
    }

    async fn pull(&self) -> Result<()> {
        match self.docker().await?.inspect_image(&self.image, None::<InspectImageOptions>).await {
            Ok(_) => return Ok(()),
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(error).internal(),
        }
        let options = CreateImageOptionsBuilder::default().from_image(&self.image).build();
        let mut steps = self.docker().await?.create_image(Some(options), None, None);
        while let Some(step) = steps.next().await {
            step.with_context(|| format!("could not download the SAML helper {}", self.image))?;
        }
        Ok(())
    }

    fn folder(&self) -> &Path {
        self.socket.parent().unwrap_or(Path::new("/"))
    }

    /// /run is empty after a reboot, so the folder is made at every start.
    async fn make_folder(&self) -> Result<()> {
        let folder = self.folder();
        tokio::fs::create_dir_all(folder).await?;
        tokio::fs::set_permissions(folder, Permissions::from_mode(0o770)).await?;
        std::os::unix::fs::chown(folder, None, Some(own_group()))?;
        Ok(())
    }

    async fn create_and_wait(&self) -> Result<()> {
        let options = CreateContainerOptionsBuilder::default().name(&self.name).build();
        self.docker().await?.create_container(Some(options), self.body()).await.internal()?;
        self.docker().await?.start_container(&self.name, None).await.internal()?;
        let began = Instant::now();
        while UnixStream::connect(&self.socket).await.is_err() {
            let found = self.inspect().await?;
            let ended = found.is_none_or(|found| {
                !is_running(&found) || found.restart_count.unwrap_or_default() > 0
            });
            if ended || began.elapsed() > START_TIMEOUT {
                let said = self.last_words().await;
                return Err(anyhow!("the SAML helper did not start: {said}").into());
            }
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    fn body(&self) -> ContainerCreateBody {
        let mount = Mount {
            source: Some(self.folder().display().to_string()),
            target: Some("/run/podnest".into()),
            typ: Some(MountType::BIND),
            ..Default::default()
        };
        ContainerCreateBody {
            image: Some(self.image.clone()),
            user: Some(format!("{USER}:{}", own_group())),
            env: Some(vec!["PODNEST_SAML_SOCKET=/run/podnest/saml.sock".into()]),
            labels: Some(HashMap::from([(PART.into(), "saml".into())])),
            host_config: Some(HostConfig {
                network_mode: Some("none".into()),
                readonly_rootfs: Some(true),
                cap_drop: Some(vec!["ALL".into()]),
                security_opt: Some(vec!["no-new-privileges".into()]),
                memory: Some(MEMORY),
                memory_swap: Some(MEMORY),
                pids_limit: Some(64),
                mounts: Some(vec![mount]),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                    ..Default::default()
                }),
                log_config: Some(HostConfigLogConfig {
                    typ: Some("json-file".into()),
                    config: Some(HashMap::from([
                        ("max-size".into(), "1m".into()),
                        ("max-file".into(), "2".into()),
                    ])),
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    async fn last_words(&self) -> String {
        let options = LogsOptionsBuilder::default().stdout(true).stderr(true).tail("5").build();
        let Ok(docker) = self.docker().await else { return "Docker is gone".into() };
        let logs = docker.logs(&self.name, Some(options));
        let lines: Vec<String> =
            logs.filter_map(async |line| Some(line.ok()?.to_string())).collect().await;
        match lines.concat().trim() {
            "" => "it said nothing".into(),
            said => said.to_owned(),
        }
    }

    async fn remove(&self) -> Result<()> {
        // It keeps nothing, so there is no reason to wait for it.
        let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
        match self.docker().await?.remove_container(&self.name, Some(options)).await {
            Err(error) if !is_missing(&error) => Err(error).internal(),
            _ => Ok(()),
        }
    }
}

async fn is_wanted(db: &Db) -> Result<bool> {
    let on = Entity::find().filter(Column::Kind.eq(SsoKind::Saml)).filter(Column::Enabled.eq(true));
    Ok(on.count(db.read()).await.internal()? > 0)
}

fn own_group() -> u32 {
    rustix::process::getegid().as_raw()
}

fn is_ours(found: &ContainerInspectResponse) -> bool {
    let labels = found.config.as_ref().and_then(|config| config.labels.as_ref());
    labels.and_then(|labels| labels.get(PART)).is_some_and(|part| part == "saml")
}

fn is_running(found: &ContainerInspectResponse) -> bool {
    found.state.as_ref().and_then(|state| state.running) == Some(true)
}

fn is_missing(error: &DockerError) -> bool {
    matches!(error, DockerError::DockerResponseServerError { status_code: 404, .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn docker_is_asked_only_when_there_is_a_reason() {
        let good = Last { wanted: true, worked: true, at: Instant::now() };
        let failed = Last { wanted: true, worked: false, at: Instant::now() };
        assert!(good.is_enough_for(true) && failed.is_enough_for(true));
        assert!(!good.is_enough_for(false), "switched off since");
        tokio::time::advance(RETRY_AFTER).await;
        assert!(good.is_enough_for(true));
        assert!(!failed.is_enough_for(true), "tried again");
        tokio::time::advance(CHECK_EVERY).await;
        assert!(!good.is_enough_for(true));
    }
}
