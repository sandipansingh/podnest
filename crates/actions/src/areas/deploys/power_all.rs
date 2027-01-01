//! Stops or starts everything in an environment at once, such as one for tests over night.
//!
//! Each one stops as with its own button, and keeps its data. Databases go on, because others may
//! use them.

use podnest_db::entities::services;

use super::*;
use crate::areas::{
    compose::{StartCompose, StopCompose},
    environments::Place,
};

#[derive(Serialize, Deserialize)]
pub struct StopAll {
    pub environment_id: String,
    /// Only these, for an undo. Empty means all.
    #[serde(default)]
    pub only: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
pub struct StartAll {
    pub environment_id: String,
    /// Only these, for an undo. Empty means all.
    #[serde(default)]
    pub only: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct SwitchedAll {
    /// The IDs of those that were stopped or started.
    pub services: Vec<String>,
}

/// Those that can change, and a sentence for each of the others that has to be left out. One that is
/// already as wanted is not worth a word.
async fn sort(
    tx: &WriteTx,
    environment_id: &str,
    only: Option<&[String]>,
    stop: bool,
) -> Result<(Vec<services::Model>, Vec<String>)> {
    let kinds = [ServiceKind::App, ServiceKind::Compose, ServiceKind::Template];
    let all = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(environment_id))
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::Kind.is_in(kinds))
        .order_by_asc(services::Column::Id)
        .all(&**tx)
        .await?;
    let (mut wanted, mut left_out) = (Vec::new(), Vec::new());
    for service in all {
        if only.is_some_and(|only| !only.contains(&service.id)) {
            continue;
        }
        let is_app = service.kind == ServiceKind::App;
        let stopped = match is_app {
            true => is_stopped(&**tx, &service.id).await?,
            false => service.settings.0["stopped"] == true,
        };
        // An app without a version that visitors see has nothing to stop.
        if stopped == stop || is_app && service.live_deploy_id.is_none() {
            continue;
        }
        let id = service.id.clone();
        let look = match (is_app, stop) {
            (true, true) => StopApp { id }.preview(tx).await,
            (true, false) => StartApp { id }.preview(tx).await,
            (false, true) => StopCompose { id }.preview(tx).await,
            (false, false) => StartCompose { id }.preview(tx).await,
        };
        match look {
            Ok(_) => wanted.push(service),
            Err(Error::Internal(error)) => return Err(Error::Internal(error)),
            Err(error) => left_out.push(format!(
                "\"{}\" is left out. {}",
                service.name,
                error.public_message()
            )),
        }
    }
    Ok((wanted, left_out))
}

macro_rules! switch_all {
    ($action:ident, $name:literal, $stop:literal, $opposite:ident, $app:ident, $compose:ident,
     $nothing:literal) => {
        register_action!($action);

        #[async_trait]
        impl Action for $action {
            const NAME: &'static str = $name;
            const PERMISSION: &'static str = "services.update";
            const RISK: Risk = Risk::Risky;
            type Output = SwitchedAll;

            /// A role covers a whole environment, so nobody needs to be asked about each app.
            async fn target(&self, tx: &WriteTx) -> Result<Target> {
                let place = Place::find_active(&**tx, &self.environment_id).await?;
                Ok(place.target("environment", &self.environment_id))
            }

            async fn preview(&self, tx: &WriteTx) -> Result<Change> {
                let (wanted, mut warnings) =
                    sort(tx, &self.environment_id, self.only.as_deref(), $stop).await?;
                if wanted.is_empty() {
                    warnings.insert(0, $nothing.to_owned());
                    return Err(Error::conflict(warnings.join(" ")));
                }
                let names: Vec<_> = wanted.iter().map(|service| &service.name).collect();
                Ok(Change {
                    // Without the names, so that an undo still works after somebody has started one
                    // of them.
                    before: json!({ "stopped": !$stop }),
                    after: json!({ "stopped": $stop, "apps": names }),
                    warnings,
                })
            }

            async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(SwitchedAll, Undo)> {
                let (wanted, _) =
                    sort(tx, &self.environment_id, self.only.as_deref(), $stop).await?;
                let mut services = Vec::new();
                for service in wanted {
                    let id = service.id;
                    services.push(id.clone());
                    match service.kind {
                        ServiceKind::App => drop($app { id }.apply(cx, tx).await?),
                        _ => drop($compose { id }.apply(cx, tx).await?),
                    }
                }
                let undo = Undo::Run {
                    action: $opposite::NAME,
                    args: json!({ "environment_id": self.environment_id, "only": services }),
                    expects: json!({ "stopped": $stop }),
                };
                Ok((SwitchedAll { services }, undo))
            }
        }
    };
}

switch_all!(
    StopAll,
    "services.stop_all",
    true,
    StartAll,
    StopApp,
    StopCompose,
    "Nothing runs here that can be stopped."
);
switch_all!(
    StartAll,
    "services.start_all",
    false,
    StopAll,
    StartApp,
    StartCompose,
    "Nothing here is stopped."
);
