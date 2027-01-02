//! The one way to a server's Docker. `LocalHost` is the server Podnest runs on. Stage 4 adds
//! servers reached over SSH.

mod apart;
pub(crate) mod beside;
mod check;
pub(crate) mod exec;
mod local;
pub(crate) mod logs;
mod on_server;
mod one_image;
mod owner;
pub mod registry;
mod space;
mod usage;

use std::{collections::BTreeMap, pin::Pin, time::Duration};

use async_trait::async_trait;
use bollard::Docker;
use futures_util::stream::BoxStream;
use podnest_actions::areas::gpu::ServerGpus;
use podnest_core::{ContainerCommand, ContainerSpec, Error, LogLine, Result};
use podnest_integrations::registries::Login;
use tokio::io::AsyncRead;

use crate::inspect::{Inside, ServerShell};

pub use apart::{AS_FAST_AS_THE_DISK, Apart, FILES, Files, KEPT};
pub(crate) use beside::IMAGE as HELPER_IMAGE;
pub(crate) use check::{check, check_labels};
pub(crate) use exec::Running;
pub use local::LocalHost;
pub(crate) use local::{
    MOST_OUTPUT, MOST_PROCESSES, RIGHTS_NO_APP_HAS, labels, runtime, to_health, to_mount, to_part,
    to_ulimits,
};
pub(crate) use on_server::lead_visitors;
pub use on_server::{Task, kept_out};
pub(crate) use one_image::{each, only};
pub use space::{SpaceOf, SpaceUsed};
pub(crate) use usage::of_server;

/// On every container, network and volume Podnest makes, with the value `true`. The uninstaller
/// finds them by it.
pub const MANAGED: &str = "dev.podnest.managed";
/// On each container in the server's own network, with the ID of the app that it belongs to.
pub const HOST_NETWORK: &str = "dev.podnest.host-network";
/// Holds the ID of the environment a container or network belongs to.
pub const ENVIRONMENT: &str = "dev.podnest.environment";
/// On the container that checks a backup, with the ID of the backup. A volume that is made for a
/// container with this label gets it too.
pub const CHECK: &str = "dev.podnest.check";

/// Builds stop before this much space is left, so that Podnest can always save its own data.
pub const RESERVED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Docker on one server.
///
/// `id` is a container's ID or its name. A container or image that does not exist is
/// `Error::NotFound`, except where a method says otherwise. Containers that Podnest did not make
/// are treated as if they did not exist.
#[async_trait]
pub trait Host: Send + Sync {
    /// Makes the network of an environment if it is missing. `subnet` comes from `next_subnet`.
    async fn ensure_network(&self, environment_id: &str, subnet: &str) -> Result<()>;
    /// Creates and starts a container and returns its ID. The image must already be on the server,
    /// and the environment's network must exist, except for an `offline` one. Named volumes are made if they are missing. After
    /// a failure, no container is left behind.
    ///
    /// `Error::Invalid` for a specification that would endanger others. Most of all, a name or an
    /// alias must not hold a dot or start with `podnest-`: Caddy finds an app as
    /// `<container>.<network>`, and Docker would prefer an alias with exactly that text, so an app
    /// could receive the visitors of another one or of the dashboard. Folders that lead to control
    /// of the server cannot be mounted.
    ///
    /// `Error::Forbidden` for any other folder of the server unless `server_folders` is set, and
    /// `Error::Conflict` for a volume of another environment. Labels that start with `com.docker.`
    /// or `dev.podnest.part` are dropped, and an image that has the second kind is refused.
    async fn start(&self, spec: &ContainerSpec) -> Result<String>;
    /// Asks a container to stop, and kills it after `grace`. Stopping a stopped one is fine.
    async fn stop(&self, id: &str, grace: Duration) -> Result<()>;
    /// Stops a running container like `stop` and starts the same one again, with all that it has
    /// written.
    async fn restart(&self, _id: &str, _grace: Duration) -> Result<()> {
        Err(Error::NotBuiltYet)
    }
    /// Gives a container another name. It keeps running, and its aliases stay.
    async fn rename(&self, _id: &str, _name: &str) -> Result<()> {
        Err(Error::NotBuiltYet)
    }
    /// Kills and removes a container, but keeps its named volumes. Removing a missing one is fine.
    async fn remove(&self, id: &str) -> Result<()>;
    /// `None` when there is no such container.
    async fn state(&self, id: &str) -> Result<Option<ContainerState>>;
    /// Where a container has volumes, and these of its env vars. `None` when there is no such
    /// container.
    async fn folders(&self, _id: &str, _env: &[&str]) -> Result<Option<Folders>> {
        Err(Error::NotBuiltYet)
    }
    /// The same for an image that is on the server: the volumes that Docker makes for it by itself.
    async fn image_folders(&self, _image: &str, _env: &[&str]) -> Result<Folders> {
        Err(Error::NotBuiltYet)
    }
    /// Only the containers Podnest made, stopped ones included.
    async fn list(&self) -> Result<Vec<ContainerState>>;
    /// The lines since a time, oldest first. With `follow`, it goes on until the container stops.
    async fn logs(
        &self,
        id: &str,
        since_ms: i64,
        follow: bool,
    ) -> Result<BoxStream<'static, Result<LogLine>>>;
    /// The newest lines that are there now, oldest first. It does not wait for more.
    async fn last_logs(
        &self,
        _id: &str,
        _lines: u32,
    ) -> Result<BoxStream<'static, Result<LogLine>>> {
        Err(Error::NotBuiltYet)
    }
    /// Runs a command inside a running container and waits for it. All output is kept in memory, so
    /// use `exec_stream` for anything large.
    async fn exec(&self, id: &str, command: &[String]) -> Result<ExecOutput>;
    /// Like `exec`, for a command that needs a secret.
    async fn exec_with(&self, _id: &str, _command: &ContainerCommand) -> Result<ExecOutput> {
        Err(Error::NotBuiltYet)
    }
    /// Runs a command in a small container of its own that shares the network of a running one, and
    /// waits for it. The command sees the ports of that container and has the programs of busybox.
    /// It must end by itself. Many images have no shell, so `exec` cannot do this.
    async fn run_beside(&self, _id: &str, _command: &[String]) -> Result<ExecOutput> {
        Err(Error::NotBuiltYet)
    }
    /// The same with a `wget` that can speak every kind of HTTPS.
    async fn run_beside_with_https(&self, id: &str, command: &[String]) -> Result<ExecOutput> {
        self.run_beside(id, command).await
    }
    /// Runs a program in a container of its own, apart from all apps, and waits for it. It must end
    /// by itself.
    async fn run_apart(&self, _apart: &Apart) -> Result<ExecOutput> {
        Err(Error::NotBuiltYet)
    }
    /// Runs a command inside a running container and returns what it writes while it runs, such as
    /// a database dump. `input` is what the command reads, such as a dump to restore.
    ///
    /// **Read it to the end, even for a restore.** Only then is the command done, and only then is
    /// it known whether it worked: if it did not, the last read fails with the reason, so half a
    /// dump cannot pass for a whole one. If `input` breaks off, the last read fails too, but the
    /// command only sees that its input ended. A restore should therefore go into a new database
    /// that replaces the old one afterwards. A command that ends well without reading all of `input`
    /// counts as a success.
    ///
    /// Dropping it early does not stop the command for certain.
    async fn exec_stream(
        &self,
        id: &str,
        command: &[String],
        input: Option<BoxRead>,
    ) -> Result<BoxRead>;
    /// Like `exec_stream`, for a command that needs a secret.
    async fn exec_stream_with(
        &self,
        _id: &str,
        _command: &ContainerCommand,
        _input: Option<BoxRead>,
    ) -> Result<BoxRead> {
        Err(Error::NotBuiltYet)
    }
    /// Runs a command on the server itself, outside of every container and as its most powerful
    /// user, and returns what it writes while it runs. How it ended is not told. Dropping it early
    /// does not stop the command. Whoever calls this must know that the owner of the install asked
    /// for it.
    async fn run_on_server(&self, _task: Task, _command: &[String]) -> Result<BoxRead> {
        Err(Error::NotBuiltYet)
    }
    /// Like `run_on_server`, but only makes the container and returns its name. Attach to it and
    /// start it through `inside`. For a terminal.
    async fn make_on_server(&self, _task: Task, _command: &[String]) -> Result<String> {
        Err(Error::NotBuiltYet)
    }
    /// Loads one image from the output of `docker save` or BuildKit's `type=docker`, and returns
    /// its ID.
    async fn load_image(&self, tar: BoxRead) -> Result<String>;
    /// The opposite of `load_image`, for another server. Read it to the end: only then is it whole.
    /// It holds no other name than this one, whatever the server says.
    async fn save_image(&self, _image: &str) -> Result<BoxRead> {
        Err(Error::NotBuiltYet)
    }
    /// Downloads an image such as `postgres:17`, unless it is already on the server. The error of a
    /// missing one is written for the person who chose it. Only public images.
    ///
    /// Not for a name that a user typed: use `take_image` for that. This one also accepts a copy
    /// that is already on the server, and that can be private to another team.
    async fn pull_image(&self, image: &str) -> Result<()>;
    /// Downloads what an image such as `nginx:latest` is now, gives it a second name that no later
    /// download can move, and returns the port it says it listens on.
    ///
    /// It never uses a copy that is only on the server, because that can be another team's app.
    ///
    /// The login goes to whatever registry the image names, so take it from
    /// `podnest_integrations::registries::login_for`, which checks that.
    async fn take_image(
        &self,
        _image: &str,
        _login: Option<&Login>,
        _name: &str,
    ) -> Result<Option<u16>> {
        Err(Error::NotBuiltYet)
    }
    /// Changes when the image behind this name does. `None` if the server has none.
    async fn image_id(&self, _name: &str) -> Result<Option<String>> {
        Err(Error::NotBuiltYet)
    }
    /// Gives an image that is on the server a second name. Only for names that Podnest chose.
    async fn name_image(&self, _image: &str, _name: &str) -> Result<()> {
        Err(Error::NotBuiltYet)
    }
    /// Removing a missing image is fine.
    async fn remove_image(&self, image: &str) -> Result<()>;
    /// Deletes a volume with its data, forever. Only volumes Podnest made are touched, and a missing
    /// one is fine. `Error::Conflict` while a container uses it, even a stopped one.
    async fn remove_volume(&self, name: &str) -> Result<()>;
    /// The volumes that were made for the checks of backups, by name, with their labels.
    async fn check_volumes(&self) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
        Err(Error::NotBuiltYet)
    }
    /// The names of the volumes Podnest made for an environment.
    async fn volumes(&self, _environment_id: &str) -> Result<Vec<String>> {
        Err(Error::NotBuiltYet)
    }
    /// The names of the running containers that have a volume, whoever made them, each with the ID of
    /// its service if it has one.
    async fn users_of(&self, _volume: &str) -> Result<Vec<(String, Option<String>)>> {
        Err(Error::NotBuiltYet)
    }
    /// Every version of an image that is on the server, such as `shop:1` and `shop:2` for `shop`.
    async fn images(&self, _name: &str) -> Result<Vec<String>> {
        Err(Error::NotBuiltYet)
    }
    /// Removes the network of an environment. `caddy` is the name of Podnest's own Caddy, which is
    /// taken out of it first. Only a network that Podnest made is touched, and a missing one is fine.
    /// `Error::Conflict` while any other container is in it, even a stopped one.
    async fn remove_network(&self, _environment_id: &str, _caddy: &str) -> Result<()> {
        Err(Error::NotBuiltYet)
    }
    /// Docker itself, only for `crate::sandboxes`, whose containers have limits that no app has, and
    /// for `crate::team_moves`, which takes running containers out of a network and puts them back.
    /// The first is for short questions, the second for what takes long.
    async fn for_sandboxes(&self) -> Result<[Docker; 2]> {
        Err(Error::NotBuiltYet)
    }
    /// What images must be made for to run here, such as `linux/arm64`. `None` if Docker does not say.
    async fn platform(&self) -> Result<Option<String>> {
        Ok(None)
    }

    /// The server's NVIDIA cards, and what is missing before an app can use them. `looked_at` stays
    /// empty.
    async fn gpus(&self) -> Result<ServerGpus> {
        Err(Error::NotBuiltYet)
    }
    /// The disk that holds Docker's images and volumes. Fails when Docker does not answer.
    async fn disk(&self) -> Result<DiskSpace>;
    /// The disk that Docker keeps images on. Deleting images makes room there and nowhere else, and
    /// `disk` can be about another one.
    async fn image_disk(&self) -> Result<DiskSpace> {
        self.disk().await
    }
    /// The disk space that the containers and volumes of a service take now. All files are counted,
    /// so it can take minutes, but never much longer than four.
    async fn space(&self, _of: SpaceOf<'_>) -> Result<SpaceUsed> {
        Err(Error::NotBuiltYet)
    }
    /// What each running container Podnest made uses now.
    async fn usage(&self) -> Result<Vec<ContainerUsage>>;
    /// What the whole server uses now, with everything that runs on it.
    async fn server_usage(&self) -> Result<ServerUsage>;
    /// Docker itself, without any of the checks here. Only for `inspect`, which has its own.
    async fn inside(&self) -> Result<Inside> {
        Err(Error::NotBuiltYet)
    }
    /// A shell on the server itself, with columns and rows. Only for `inspect`: `web` has checked
    /// who asks, and that it is switched on for this server.
    async fn shell(&self, _size: (u16, u16)) -> Result<ServerShell> {
        Err(Error::NotBuiltYet)
    }
}

pub type BoxRead = Pin<Box<dyn AsyncRead + Send>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerState {
    pub id: String,
    pub name: String,
    /// When it was made, by the clock of its server.
    pub made_ms: i64,
    pub running: bool,
    /// It crashed, and Docker will start it again soon.
    pub restarting: bool,
    /// Empty while it runs, and when it never ran.
    pub exit_code: Option<i64>,
    pub restarts: u32,
    /// If this is true, it ran out of memory. Docker 28 often forgets to say so, see
    /// `perhaps_out_of_memory`.
    pub out_of_memory: bool,
    /// Empty while it does not run, or when it has no test.
    pub health: Option<Health>,
    pub labels: BTreeMap<String, String>,
    /// How long it may take to stop, if it was made with a time of its own.
    pub stop_seconds: Option<u32>,
}

/// Where a container or an image keeps files that do not go with its own disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folders {
    /// Only those that were asked for.
    pub env: BTreeMap<String, String>,
    /// The name of the volume at each place. `None` is one without a name, which is deleted
    /// together with its container, or a folder of the server.
    pub volumes: BTreeMap<String, Option<String>>,
}

impl ContainerState {
    /// Linux killed it, or a person did, or it did not stop in time. Only good for explaining a
    /// crash that nobody asked for: then it was nearly always the memory.
    pub fn perhaps_out_of_memory(&self) -> bool {
        self.out_of_memory || self.exit_code == Some(KILLED)
    }
}

/// The exit code of a program that was ended with SIGKILL.
pub(crate) const KILLED: i64 = 128 + 9;

/// What the test of a container says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Starting,
    Healthy,
    Unhealthy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub exit_code: i64,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

/// The CPU and network numbers only grow while a container runs, and start at 0 again with it. Take
/// the difference between two readings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerUsage {
    pub id: String,
    pub name: String,
    pub labels: BTreeMap<String, String>,
    /// One core that is busy for a second adds a billion.
    pub cpu_total_ns: u64,
    /// Without cached files, which the server takes back when it needs the memory.
    pub memory_bytes: u64,
    pub net_in: u64,
    pub net_out: u64,
}

/// The CPU numbers count all cores together since the server started. The share in use between two
/// readings is `busy / (busy + idle)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerUsage {
    pub cpu_busy_ns: u64,
    pub cpu_idle_ns: u64,
    pub memory_total_bytes: u64,
    /// Without cached files.
    pub memory_used_bytes: u64,
    /// The part of the disk that is used as memory. 0 without one.
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

impl DiskSpace {
    pub fn is_full(&self) -> bool {
        self.free_bytes < RESERVED_BYTES
    }

    /// Call this before a build. The error is written for the person who started it.
    pub fn check_room_for_build(&self) -> Result<()> {
        if !self.is_full() {
            return Ok(());
        }
        Err(Error::conflict(format!(
            "The server's disk is almost full: {:.1} GB is free, and builds need at least 2 GB. \
             Free some space and try again.",
            self.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn builds_stop_before_the_last_two_gigabytes() {
        let disk = |free_bytes| DiskSpace { total_bytes: 40 * GB, free_bytes };
        assert!(!disk(2 * GB).is_full());
        assert!(disk(2 * GB).check_room_for_build().is_ok());

        let full = disk(GB + GB / 2);
        assert!(full.is_full());
        let message = full.check_room_for_build().unwrap_err().public_message();
        assert!(message.contains("disk") && message.contains("1.5 GB"), "{message}");
    }

    #[test]
    fn a_stand_in_can_take_the_place_of_docker() {
        fn takes(_: Option<std::sync::Arc<dyn Host>>) {}
        takes(None);
    }
}
