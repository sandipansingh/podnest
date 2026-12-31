//! When `engine` works on servers.

use podnest_actions::{
    Action,
    areas::servers::{CheckServer, cloud::REMOVE},
};
use podnest_core::Error;
use podnest_db::queue::JobKind;

use super::LOOK_EVERY;
use crate::{
    repair::repair_server,
    work::{Every, Handler},
};

inventory::submit! {
    Every {
        name: "servers",
        seconds: LOOK_EVERY.as_secs(),
        run: |engine| Box::pin(async move { engine.servers.look().await }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: CheckServer::NAME,
        run: |engine, job, stop| Box::pin(async move {
            let work = async {
                engine.servers.check(&job.server_id).await?;
                // Its apps start again now, not a minute later.
                repair_server(&engine, &job.server_id).await.map(drop)
            };
            tokio::select! {
                () = stop.cancelled() => Err(Error::conflict("The check was stopped.")),
                result = work => result,
            }
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: REMOVE,
        run: |engine, job, _| Box::pin(async move {
            engine.servers.remove_from_cloud(&job.server_id).await
        }),
    }
}
