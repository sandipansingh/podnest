//! What makes `Databases` run: the jobs of the actions, and a repair every minute.

use podnest_actions::areas::databases::APPLY;
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{entities::servers, queue::JobKind, sea_orm::EntityTrait};

use super::Databases;
use crate::{
    Engine,
    work::{Every, Handler},
};

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: APPLY,
        run: |engine, job, _| Box::pin(async move {
            let service_id = job.payload["service_id"].as_str();
            let service_id = service_id.ok_or_else(|| anyhow::anyhow!("no service")).internal()?;
            on(&engine, &job.server_id)?.apply(service_id).await
        }),
    }
}

inventory::submit! {
    Every { name: "databases", seconds: 60, run: |engine| Box::pin(async move { repair(&engine).await }) }
}

fn on(engine: &Engine, server_id: &str) -> Result<Databases> {
    let host = engine.host(server_id)?;
    Ok(Databases::new(engine.cx.db.clone(), engine.cx.secrets.clone(), host))
}

/// One server that cannot be reached does not keep the others waiting.
async fn repair(engine: &Engine) -> Result<()> {
    for server in servers::Entity::find().all(engine.cx.db.read()).await? {
        let repaired = async { on(engine, &server.id)?.repair(&server.id).await };
        match repaired.await {
            Ok(done) => {
                if !done.repaired.is_empty() {
                    tracing::warn!("repaired the databases {:?}", done.repaired);
                }
                for (id, error) in done.failed {
                    tracing::error!("the database {id} could not be repaired: {error}");
                }
            }
            Err(Error::NotBuiltYet) => {}
            Err(error) => {
                tracing::error!("the databases of {} were not checked: {error}", server.id)
            }
        }
    }
    Ok(())
}
