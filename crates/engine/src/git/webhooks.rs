//! Creates webhooks at Git hosts. See `podnest_actions::areas::git::webhooks`.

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

use crate::{Engine, work::Handler};

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { create(&engine, job).await }),
    }
}

/// A person waits for the result, so it is tried only once.
async fn create(engine: &Engine, job: Job) -> Result<()> {
    let WebhookJob { connection_id, repo, .. } = serde_json::from_value(job.payload).internal()?;
    let domain = engine.config.dashboard_domain.as_deref().ok_or_else(|| {
        Error::conflict("Podnest needs a domain first, so that the Git host can reach it.")
    })?;
    let row = connections::Entity::find_by_id(&connection_id).one(engine.cx.db.read()).await?;
    let row = row.ok_or_else(|| Error::not_found("connection"))?;
    let address = format!("https://{domain}/api/v1/hooks/git/{connection_id}");
    open::<dyn GitHost>(&engine.cx, &row).await?.make_hook(&repo, &address).await
}
