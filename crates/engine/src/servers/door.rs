//! A socket on this side that leads to one on the other server. Everything that talks to Docker or
//! Caddy here can then use the other server in the same way.

use std::{path::PathBuf, sync::Arc};

use podnest_core::Result;
use tempfile::TempDir;
use tokio::{io::copy_bidirectional, net::UnixListener, task::JoinHandle};

use super::link::Link;

pub struct Door {
    path: PathBuf,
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
        let task = tokio::spawn(async move {
            while let Ok((mut here, _)) = listener.accept().await {
                let (link, socket) = (link.clone(), socket.clone());
                tokio::spawn(async move {
                    match link.open(&socket, own).await {
                        Ok(mut way) => {
                            // An end without a goodbye is normal, such as a log nobody follows
                            // any more.
                            copy_bidirectional(&mut here, &mut way.stream).await.ok();
                            way.close().await;
                        }
                        Err(error) => tracing::warn!("{error}"),
                    }
                });
            }
        });
        Ok(Self { path, task, _folder: folder })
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
