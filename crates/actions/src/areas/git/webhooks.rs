//! Creates the webhook of a repository at its Git host, so that nobody has to copy an address and a
//! secret there. `engine` talks to the host, in `podnest_engine::git`.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    kinds::ConnectionKind,
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
};
use podnest_integrations::git::MAKES_HOOKS;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{
        connections::{find, read_settings, seal, target_of},
        databases::password,
    },
    register_action,
};

/// The name of the job's handler.
pub const HANDLER: &str = "git.webhook";

/// What such a job holds.
#[derive(Serialize, Deserialize)]
pub struct WebhookJob {
    pub handler: String,
    pub connection_id: String,
    pub repo: String,
}

/// If the connection has no hook secret yet, it gets a random one.
#[derive(Serialize, Deserialize)]
pub struct CreateWebhook {
    pub connection_id: String,
    /// The host's full name for it, such as `acme/shop`.
    pub repo: String,
}

#[derive(Debug, Serialize)]
pub struct WebhookSent {
    pub id: String,
    pub job_id: String,
}

register_action!(CreateWebhook);

#[async_trait]
impl Action for CreateWebhook {
    const NAME: &'static str = "git.create_webhook";
    const PERMISSION: &'static str = "connections.update";
    /// It changes something outside Podnest.
    const RISK: Risk = Risk::Risky;
    type Output = WebhookSent;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.connection_id).await.map(|row| target_of(&row.team_id, &row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.connection_id).await?;
        if row.kind != ConnectionKind::Git || !MAKES_HOOKS.contains(&&*row.provider) {
            return Err(Error::conflict(
                "Podnest can only create webhooks at GitLab, Gitea and Forgejo.",
            ));
        }
        // The settings are sealed, so here nobody knows whether it has one.
        let secret = "a new one, if there is none yet";
        let after = json!({ "webhook_at": row.name, "repo": self.repo()?, "hook_secret": secret });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(WebhookSent, Undo)> {
        let row = find(tx, &self.connection_id).await?;
        let repo = self.repo()?.to_owned();
        let mut settings = read_settings(&cx.secrets, &row)?;
        if settings.get("hook_secret").is_none_or(|secret| secret.expose().is_empty()) {
            settings.insert("hook_secret".to_owned(), password::random()?);
            let sealed = seal(&cx.secrets, &row.id, &settings)?;
            let mut row = row.clone().into_active_model();
            row.settings_sealed = Set(sealed.into());
            row.update(&**tx).await?;
        }
        let payload = WebhookJob {
            handler: HANDLER.to_owned(),
            connection_id: self.connection_id.clone(),
            repo,
        };
        let job = NewJob {
            kind: JobKind::Check,
            payload: serde_json::to_value(payload).internal()?,
            server_id: LOCAL_SERVER.to_owned(),
            // A team has one at a time, because all teams share the few places for such jobs. And two
            // at once could both find no webhook, and make two.
            group_key: Some(format!("{HANDLER}:{}", row.team_id)),
            run_at_ms: cx.clock.now_ms(),
        };
        let job_id = queue::enqueue(tx, job).await?;
        let reason = "Delete the webhook in the repository's settings at the Git host.".to_owned();
        Ok((WebhookSent { id: self.connection_id.clone(), job_id }, Undo::Impossible { reason }))
    }
}

impl CreateWebhook {
    fn repo(&self) -> Result<&str> {
        let repo = self.repo.trim();
        if repo.is_empty() || repo.len() > 500 || repo.chars().any(char::is_control) {
            return Err(Error::invalid("repo", "Choose a repository."));
        }
        Ok(repo)
    }
}
