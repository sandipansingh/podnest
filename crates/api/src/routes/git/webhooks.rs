//! Creating a webhook at a Git host.

use std::time::Duration;

use axum::extract::{Path, State};
use podnest_actions::areas::git::webhooks::CreateWebhook;
use podnest_core::{Error, Result};
use podnest_db::{entities::jobs, kinds::JobState, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes};

pub fn routes(routes: Routes) -> Routes {
    routes.change::<CreateWebhook>(routes!(create))
}

/// How long a person waits for the Git host.
const WAIT: Duration = Duration::from_secs(15);

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewWebhook {
    /// The name that `GET /connections/{id}/repos` gives, such as `acme/shop`.
    pub repo: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MadeWebhook {
    /// The connection
    pub id: String,
    /// `false` if the Git host did not answer within 15 seconds. It may still be created after that.
    pub created: bool,
}

/// Create the webhook of a repository at its Git host
///
/// Only at GitLab, Gitea and Forgejo. One that already goes to this Podnest is replaced. If the
/// connection has no hook secret yet, it gets one. If the host refuses it, the error says why.
#[utoipa::path(post, path = "/connections/{id}/webhooks", operation_id = "create_webhook",
    params(("id" = String, Path)), request_body = NewWebhook,
    responses((status = 200, body = Changed<MadeWebhook>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(connection_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewWebhook>,
) -> Result<ChangeAnswer<MadeWebhook>, ApiError> {
    let action = CreateWebhook { connection_id, repo: new.repo };
    let done = match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(done) => done,
        ChangeAnswer::Preview(change) => return Ok(ChangeAnswer::Preview(change)),
        ChangeAnswer::Waiting { plan_id, change } => {
            return Ok(ChangeAnswer::Waiting { plan_id, change });
        }
    };
    let created = match tokio::time::timeout(WAIT, finished(&state, &done.value.job_id)).await {
        Ok(result) => result.map(|()| true)?,
        Err(_) => false,
    };
    let value = MadeWebhook { id: done.value.id, created };
    Ok(ChangeAnswer::Done(Changed { value, audit_event_id: done.audit_event_id }))
}

/// Waits until `engine` has spoken to the host.
async fn finished(state: &AppState, job_id: &str) -> Result<()> {
    loop {
        let job = jobs::Entity::find_by_id(job_id).one(state.cx.db.read()).await?;
        let job = job.ok_or_else(|| Error::not_found("job"))?;
        match job.state {
            JobState::Done => return Ok(()),
            JobState::Failed | JobState::Canceled => {
                let reason = job.error.unwrap_or_else(|| "It was stopped.".to_owned());
                return Err(Error::conflict(format!("The webhook was not created. {reason}")));
            }
            JobState::Waiting | JobState::Running => {}
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
