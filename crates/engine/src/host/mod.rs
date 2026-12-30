//! The one way to a server's Docker. `LocalHost` is the server Podnest runs on. Stage 4 adds
//! servers reached over SSH.

mod beside;
mod check;
mod local;
mod logs;

use std::{collections::BTreeMap, pin::Pin, time::Duration};

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use podnest_core::{ContainerSpec, Error, LogLine, Result};
use tokio::io::AsyncRead;

pub use local::LocalHost;

/// On every container, network and volume Podnest makes, with the value `true`. The uninstaller
/// finds them by it.
pub const MANAGED: &str = "dev.podnest.managed";
/// Holds the ID of the environment a container or network belongs to.
pub const ENVIRONMENT: &str = "dev.podnest.environment";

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
    /// and the environment's network must exist. Named volumes are made if they are missing. After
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
    /// Kills and removes a container, but keeps its named volumes. Removing a missing one is fine.
    async fn remove(&self, id: &str) -> Result<()>;
    /// `None` when there is no such container.
    async fn state(&self, id: &str) -> Result<Option<ContainerState>>;
    /// Only the containers Podnest made, stopped ones included.
    async fn list(&self) -> Result<Vec<ContainerState>>;
    /// The lines since a time, oldest first. With `follow`, it goes on until the container stops.
    async fn logs(
        &self,
        id: &str,
        since_ms: i64,
        follow: bool,
    ) -> Result<BoxStream<'static, Result<LogLine>>>;
    /// Runs a command inside a running container and waits for it.
    async fn exec(&self, id: &str, command: &[String]) -> Result<ExecOutput>;
    /// Runs a command in a small container of its own that shares the network of a running one, and
    /// waits for it. The command sees the ports of that container and has the programs of busybox.
    /// It must end by itself. Many images have no shell, so `exec` cannot do this.
    async fn run_beside(&self, _id: &str, _command: &[String]) -> Result<ExecOutput> {
        Err(Error::NotBuiltYet)
    }
    /// Loads one image from the output of `docker save` or BuildKit's `type=docker`, and returns
    /// its ID.
    async fn load_image(&self, tar: BoxRead) -> Result<String>;
    /// Removing a missing image is fine.
    async fn remove_image(&self, image: &str) -> Result<()>;
    /// The disk that holds Docker's images and volumes. Fails when Docker does not answer.
    async fn disk(&self) -> Result<DiskSpace>;
}

pub type BoxRead = Pin<Box<dyn AsyncRead + Send>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerState {
    pub id: String,
    pub name: String,
    pub running: bool,
    /// It crashed, and Docker will start it again soon.
    pub restarting: bool,
    /// Empty while it runs, and when it never ran.
    pub exit_code: Option<i64>,
    pub restarts: u32,
    pub out_of_memory: bool,
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub exit_code: i64,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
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
