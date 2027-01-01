//! What makes `Databases` run: the jobs of the actions, and a repair every minute.

use std::sync::Arc;

use futures_util::future::join_all;
use podnest_actions::areas::{
    databases::APPLY,
    servers::{OFFLINE, WAITING},
};
use podnest_core::{OrInternal, Result};
use podnest_db::{
    entities::servers,
    queue::JobKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use super::Databases;
use crate::{
    Engine,
    host::Host,
    server_safety::Shell,
    work::{Every, Handler},
};

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: APPLY,
        run: |engine, job, _| Box::pin(async move {
            let service_id = job.payload["service_id"].as_str();
            let service_id = service_id.ok_or_else(|| anyhow::anyhow!("no service")).internal()?;
            on(&engine, &job.server_id).await?.apply(service_id).await
        }),
    }
}

inventory::submit! {
    Every { name: "databases", seconds: 60, run: |engine| Box::pin(async move { repair(&engine).await }) }
}

/// The databases on one server.
pub(crate) async fn on(engine: &Engine, server_id: &str) -> Result<Databases> {
    let host = engine.host(server_id).await?;
    let databases = Databases::new(engine.cx.db.clone(), engine.cx.secrets.clone(), host.clone());
    let databases = databases.with_shell(shell(engine, server_id, host).await?);
    Ok(Databases { server_id: Some(server_id.to_owned()), ..databases })
}

/// The way to the server itself. Whoever starts a database needs it, for its list of addresses.
pub(crate) async fn shell(engine: &Engine, server_id: &str, host: Arc<dyn Host>) -> Result<Shell> {
    Ok(match engine.servers.ssh(server_id).await? {
        Some(server) => Shell::There(server),
        None => Shell::Here(host),
    })
}

/// One server that cannot be reached does not keep the others waiting.
async fn repair(engine: &Engine) -> Result<()> {
    // One without an answer is repaired when it is back, and a new one after its first check.
    let there = servers::Entity::find()
        .filter(servers::Column::Status.is_not_in([WAITING, OFFLINE]))
        .all(engine.cx.db.read())
        .await?;
    join_all(there.iter().map(|server| repair_server(engine, &server.id))).await;
    Ok(())
}

async fn repair_server(engine: &Engine, server_id: &str) {
    let repaired = async { on(engine, server_id).await?.repair(server_id).await };
    match repaired.await {
        Ok(done) => {
            if !done.repaired.is_empty() {
                tracing::warn!("repaired the databases {:?}", done.repaired);
            }
            for (id, error) in done.failed {
                tracing::error!("the database {id} could not be repaired: {error}");
            }
        }
        Err(error) => tracing::error!("the databases of {server_id} were not checked: {error}"),
    }
}
