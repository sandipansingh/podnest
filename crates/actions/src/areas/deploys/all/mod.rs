//! Deploys everything in an environment at once, such as after an import or a copy.
//!
//! Each one gets the same [`CreateDeploy`] as with its own button, so the same rules and the same
//! queue count. What cannot be deployed is left out with a reason, and never stops the others.

use podnest_db::entities::services;

use super::*;
use crate::areas::environments::Place;

#[derive(Serialize, Deserialize)]
pub struct DeployAll {
    pub environment_id: String,
    /// Leaves out those that visitors see already.
    #[serde(default)]
    pub only_not_live: bool,
    pub trigger: DeployTrigger,
    /// The person or key that asked for it.
    pub actor_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DeployedAll {
    pub started: Vec<Started>,
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Serialize)]
pub struct Started {
    pub service_id: String,
    pub name: String,
    pub deploy_id: String,
}

#[derive(Debug, Serialize)]
pub struct Skipped {
    pub service_id: String,
    pub name: String,
    /// One or more sentences.
    pub reason: String,
}

impl DeployAll {
    pub fn new(environment_id: impl Into<String>, actor_id: impl Into<String>) -> Self {
        Self {
            environment_id: environment_id.into(),
            only_not_live: false,
            trigger: DeployTrigger::Manual,
            actor_id: Some(actor_id.into()),
        }
    }

    fn deploy(&self, service: &services::Model) -> CreateDeploy {
        let mut deploy = CreateDeploy::new(&service.id, None);
        deploy.trigger = self.trigger;
        deploy.actor_id.clone_from(&self.actor_id);
        deploy
    }

    /// Those to deploy, and those to leave out. Databases and one-click services have no deploys of
    /// their own: they run from the start.
    async fn sort(&self, tx: &WriteTx) -> Result<(Vec<services::Model>, Vec<Skipped>)> {
        let all = services::Entity::find()
            .filter(services::Column::EnvironmentId.eq(&*self.environment_id))
            .filter(services::Column::DeletedAt.is_null())
            .filter(services::Column::Kind.is_in([ServiceKind::App, ServiceKind::Compose]))
            .order_by_asc(services::Column::Id)
            .all(&**tx)
            .await?;
        let (mut wanted, mut skipped) = (Vec::new(), Vec::new());
        for service in all {
            match self.why_not(tx, &service).await? {
                None => wanted.push(service),
                Some(reason) => {
                    skipped.push(Skipped { service_id: service.id, name: service.name, reason });
                }
            }
        }
        Ok((wanted, skipped))
    }

    async fn why_not(&self, tx: &WriteTx, service: &services::Model) -> Result<Option<String>> {
        let because = |reason: &str| Ok(Some(reason.to_owned()));
        let is_live = service.live_deploy_id.is_some();
        if self.only_not_live && is_live {
            return because("It is live already.");
        }
        // A Compose project has it in its settings.
        if service.settings.0["stopped"] == true || is_stopped(&**tx, &service.id).await? {
            return because("Someone stopped it. Start it first.");
        }
        // The same as in `holds`. Somebody may have gone back because of a hole in the new version.
        if is_live && service.auto_deploy_paused_at.is_some() {
            return because(
                "Its automatic deploys are paused, so visitors would not see a new version. \
                 Resume them first.",
            );
        }
        if deploy_times::is_deploying(&**tx, &service.id).await? {
            return because("It is being deployed already.");
        }
        if deploy_times::held(&**tx, &service.id).await?.is_some() {
            return because("A deploy of it already waits for its time.");
        }
        let source = SourceSpec::find(&**tx, &service.id).await?;
        if source.is_some_and(|source| source.kind == SourceKind::Upload)
            && !has_files(tx, &service.id).await?
        {
            return because("No files were sent to it yet.");
        }
        match self.deploy(service).preview(tx).await {
            Ok(_) => Ok(None),
            Err(Error::Internal(error)) => Err(Error::Internal(error)),
            Err(error) => Ok(Some(error.public_message())),
        }
    }
}

/// Later deploys of the same files have another message, but the first one stays.
async fn has_files(tx: &WriteTx, service_id: &str) -> Result<bool> {
    let sent = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::CommitMessage.eq(UPLOADED))
        .one(&**tx);
    Ok(sent.await?.is_some())
}

register_action!(DeployAll);

#[async_trait]
impl Action for DeployAll {
    const NAME: &'static str = "deploys.create_all";
    const PERMISSION: &'static str = CreateDeploy::PERMISSION;
    /// The same as [`CreateDeploy`] without a commit: it runs only what a person set up.
    const RISK: Risk = Risk::Safe;
    type Output = DeployedAll;

    /// A role covers a whole environment, so nobody needs to be asked about each app.
    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let place = Place::find_active(&**tx, &self.environment_id).await?;
        Ok(place.target("environment", &self.environment_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let place = Place::find_active(&**tx, &self.environment_id).await?;
        let (wanted, skipped) = self.sort(tx).await?;
        let mut warnings: Vec<_> = skipped
            .iter()
            .map(|one| format!("\"{}\" is left out. {}", one.name, one.reason))
            .collect();
        for service in &wanted {
            if deploy_times::times(&**tx, &service.id).await?.is_some() {
                warnings.push(format!(
                    "\"{}\" has times without deploys. If this is one, its deploy waits until it \
                     is over.",
                    service.name
                ));
            }
        }
        let names = |live: bool| -> Vec<_> {
            let of = wanted.iter().filter(|service| service.live_deploy_id.is_some() == live);
            of.map(|service| &service.name).collect()
        };
        let after = json!({
            "environment": place.environment.name,
            "deploys": names(false),
            "deploys_again": names(true),
        });
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(DeployedAll, Undo)> {
        let (wanted, skipped) = self.sort(tx).await?;
        let mut started = Vec::new();
        for service in wanted {
            let (deploy, _) = self.deploy(&service).apply(cx, tx).await?;
            started.push(Started {
                service_id: service.id,
                name: service.name,
                deploy_id: deploy.id,
            });
        }
        let reason = "Deploys cannot be taken back. Go back to an earlier one of an app instead.";
        Ok((DeployedAll { started, skipped }, Undo::Impossible { reason: reason.to_owned() }))
    }
}

#[cfg(test)]
mod tests;
