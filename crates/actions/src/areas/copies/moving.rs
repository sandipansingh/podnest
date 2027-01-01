use podnest_db::{
    entities::{previews, volumes},
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveModelTrait, IntoActiveModel, PaginatorTrait},
};

use super::*;
use crate::areas::{
    backups::refuse_while_going_back, deploy_times::refuse_any_deploy, deploys::switch_group,
    env_vars::refuse_connected, host_network,
};

/// The name of the job's handler in `engine`, which starts the app again in the network of its new
/// environment. The payload also holds the `service_id`.
pub const MOVED: &str = "services.moved";

/// Moves an app to another environment, which may be in another project of the same team. Its
/// address, its domains and its own env vars stay.
#[derive(Serialize, Deserialize)]
pub struct ChangeEnvironment {
    pub service_id: String,
    pub environment_id: String,
}

impl ChangeEnvironment {
    async fn places(&self, tx: &WriteTx) -> Result<(Found, Place)> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        Ok((found, Place::find_active(&**tx, &self.environment_id).await?))
    }
}

register_action!(ChangeEnvironment);

#[async_trait]
impl Action for ChangeEnvironment {
    const NAME: &'static str = "services.change_environment";
    const PERMISSION: &'static str = "services.update";
    // It gets the env vars of the new environment.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    /// The same as copying it there and deleting it here. It takes its secrets along.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let (found, to) = self.places(tx).await?;
        let services = [found.service.clone()];
        let mut needs = of_original(tx, &found.target(), &services).await?;
        needs.push(("services.delete".to_owned(), found.target()));
        needs.extend(of_copy(&to.target("environment", &self.environment_id), &services));
        needs.extend(of_stores(tx, &found.target().team_id, [], &services).await?);
        // Others may deploy there, and it stays in the server's own network.
        needs.extend(host_network::needs_beside(&**tx, &self.service_id).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (found, to) = self.places(tx).await?;
        let opens = visitor_access::warning_of_move(tx, &found, &to).await?;
        let Found { service, place: from } = found;
        same_team(&from, &to)?;
        not_a_preview(&from)?;
        not_a_preview(&to)?;
        if from.environment.id == to.environment.id {
            return Err(Error::conflict("It is already in this environment."));
        }
        match service.kind {
            ServiceKind::App => {}
            // Docker ties a volume to its environment for good, so that no other one can use it.
            ServiceKind::Database => {
                let message = "The data of a database cannot leave its environment. Copy the \
                               database to the other one and restore a backup there.";
                return Err(Error::conflict(message));
            }
            _ => return Err(Error::NotBuiltYet),
        }
        // Also those in the bin, which could not come back in the new environment.
        let volumes = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(&*service.id));
        if volumes.count(&**tx).await? > 0 {
            let message = "This app has storage, perhaps in the bin, which cannot leave its \
                           environment. Copy the app instead.";
            return Err(Error::conflict(message));
        }
        let open = previews::Entity::find()
            .filter(previews::Column::ServiceId.eq(&*service.id))
            .filter(previews::Column::ClosedAt.is_null());
        if open.count(&**tx).await? > 0 {
            return Err(Error::conflict("Close its previews first."));
        }
        let message = "Wait until its deploy is over, or stop it.";
        refuse_any_deploy(&**tx, &service.id, message).await?;
        refuse_while_going_back(&**tx, &service.id).await?;
        refuse_connected(tx, &service).await?;
        let mut warnings: Vec<String> = opens.into_iter().collect();
        if service.live_deploy_id.is_some() {
            warnings.push("It does not answer for a moment, while it starts again.".to_owned());
        }
        warnings.push(
            "It can no longer reach the databases and apps of the old environment.".to_owned(),
        );
        warnings.push(
            "Until its next deploy, it keeps the env vars of the old project and environment. Going \
             back to an older version brings them back."
                .to_owned(),
        );
        Ok(Change {
            before: json!({ "environment_id": from.environment.id }),
            after: json!({
                "environment_id": to.environment.id,
                "project": to.project.name,
                "environment": to.environment.name,
            }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": service.id, "environment_id": service.environment_id }),
            expects: json!({ "environment_id": self.environment_id }),
        };
        let job = NewJob {
            kind: JobKind::Switch,
            payload: json!({ "handler": MOVED, "service_id": service.id }),
            server_id: service.server_id.clone(),
            // In line with everything else that starts or stops its versions.
            group_key: Some(switch_group(&service.id)),
            run_at_ms: cx.clock.now_ms(),
        };
        let mut row = service.into_active_model();
        row.environment_id = Set(self.environment_id.clone());
        row.update(&**tx).await?;
        limits::hold(tx, &self.environment_id, Some(&self.service_id)).await?;
        queue::enqueue(tx, job).await?;
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}
