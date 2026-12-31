//! A socket on this side that leads to one on the other server. Everything that talks to Docker or
//! Caddy here can then use the other server in the same way.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use podnest_core::Result;
use tempfile::TempDir;
use tokio::{net::UnixListener, task::JoinHandle};

use super::link::Link;

pub struct Door {
    path: PathBuf,
    broken: Arc<AtomicBool>,
    task: JoinHandle<()>,
    /// Only this user may enter it, because the socket controls the other server.
    _folder: TempDir,
}

impl Door {
    /// `own` is explained at `Link::open`.
    pub fn new(link: Arc<Link>, socket: &str, own: bool) -> Result<Self> {
        let socket: Arc<str> = socket.into();
        let folder = tempfile::Builder::new().prefix("podnest-").tempdir()?;
        let path = folder.path().join("socket");
        let listener = UnixListener::bind(&path)?;
        let broken = Arc::new(AtomicBool::new(false));
        let broke = broken.clone();
        let task = tokio::spawn(async move {
            while let Ok((here, _)) = listener.accept().await {
                let (link, socket, broke) = (link.clone(), socket.clone(), broke.clone());
                tokio::spawn(async move {
                    match link.open(&socket, own).await {
                        Ok(way) => way.carry(here, &broke).await,
                        Err(error) => tracing::warn!("{error}"),
                    }
                });
            }
        });
        Ok(Self { path, broken, task, _folder: folder })
    }

    /// Whether a connection through this door was ever lost. For whoever uses it, that looks like a
    /// normal end.
    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::SeqCst)
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.task.abort();
    }
}
