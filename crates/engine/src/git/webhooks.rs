//! Creates webhooks at Git hosts. See `podnest_actions::areas::git::webhooks`.

use std::time::Duration;

use podnest_actions::areas::{
    connections::open,
    git::webhooks::{HANDLER, WebhookJob},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::connections,
    queue::{Job, JobKind},
    sea_orm::EntityTrait,
};
use podnest_integrations::git::GitHost;
use tokio::time::timeout;

use crate::{Engine, work::Handler};

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { create(&engine, job).await }),
    }
}

/// For the whole job. A host can be slow on purpose, and all teams share the few places for such jobs.
const LONGEST: Duration = Duration::from_secs(60);

/// A person waits for the result, so it is tried only once.
async fn create(engine: &Engine, job: Job) -> Result<()> {
    let WebhookJob { connection_id, repo, .. } = serde_json::from_value(job.payload).internal()?;
    let domain = engine.config.dashboard_domain.as_deref().ok_or_else(|| {
        Error::conflict("Podnest needs a domain first, so that the Git host can reach it.")
    })?;
    let row = connections::Entity::find_by_id(&connection_id).one(engine.cx.db.read()).await?;
    let row = row.ok_or_else(|| Error::not_found("connection"))?;
    let address = format!("https://{domain}/api/v1/hooks/git/{connection_id}");
    let make =
        async { open::<dyn GitHost>(&engine.cx, &row).await?.make_hook(&repo, &address).await };
    in_time(make).await
}

async fn in_time(work: impl Future<Output = Result<()>>) -> Result<()> {
    let late = |_| Err(Error::conflict("The Git host did not answer in time."));
    timeout(LONGEST, work).await.unwrap_or_else(late)
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_host_that_never_ends_is_given_up() {
        let error = in_time(pending::<Result<()>>()).await.unwrap_err();
        assert!(error.public_message().contains("in time"));
        assert!(in_time(async { Ok(()) }).await.is_ok());
    }
}
