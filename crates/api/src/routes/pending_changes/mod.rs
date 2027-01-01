//! What is saved for an app or a Compose project, but not in its live version.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::{
        pending_changes::{self, By, Pending, PendingChangeKind, PendingKind},
        services::Found,
    },
};
use podnest_db::{
    entities::{api_keys, users},
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Routes};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PendingChanges {
    /// The version that visitors see. Without one, nothing is compared
    pub live_deploy_id: Option<String>,
    pub changes: Vec<PendingChange>,
    /// How many more there are that you may not see, such as env vars
    pub hidden: usize,
    /// Names of env vars whose value is in a secret store. Podnest cannot tell whether it changed
    /// there
    pub not_compared: Vec<String>,
    /// Whether everything could be compared. For a version from before Podnest kept its settings,
    /// this only knows its env vars
    pub complete: bool,
    /// Whether a deploy that is not over yet has all of these changes
    pub on_its_way: bool,
    /// Whether `POST /services/{id}/apply-env` can bring them to visitors without a new build
    pub without_build: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PendingChange {
    pub kind: PendingKind,
    pub name: String,
    pub change: PendingChangeKind,
    /// In the live version. Empty if there is nothing, or if it is not shown. For a volume it is
    /// the path in the app
    pub before: Option<Value>,
    /// What is saved now
    pub after: Option<Value>,
    /// Its values are never shown
    pub secret: bool,
    /// Who changed it last. Empty if you may not read the audit log, or if it does not say it
    pub by: Option<ChangedBy>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChangedBy {
    /// `person`, `api_key`, `mcp` or `system`
    pub actor_type: String,
    pub actor_id: Option<String>,
    pub actor_name: Option<String>,
    pub at: i64,
}

/// What is saved but not live yet
///
/// Only for apps and Compose projects.
#[utoipa::path(get, path = "/services/{id}/pending-changes", operation_id = "read_pending_changes",
    params(("id" = String, Path)), responses((status = 200, body = PendingChanges)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<PendingChanges> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let is_app = found.service.kind == ServiceKind::App;
    let mut all = pending_changes::find(&state.cx, db, &found).await?;

    let may = |permission: &str, kind| {
        let target = Target { id: None, kind, ..found.place.target(kind, "") };
        caller.access.allows(permission, &target)
    };
    let env_vars = may("env_vars.read", "env var");
    let volumes = may("volumes.read", "volume");
    let count = all.changes.len();
    all.changes.retain(|change| match change.kind {
        PendingKind::EnvVar => env_vars,
        PendingKind::Volume => volumes,
        PendingKind::Setting | PendingKind::Source | PendingKind::File => true,
    });
    if !env_vars {
        all.not_compared.clear();
    }

    // As for the audit log: all of it for whoever may read the team's, and else only what they did.
    let log = Target {
        team_id: found.place.project.team_id.clone(),
        project_id: None,
        environment_id: None,
        kind: "audit log",
        id: None,
    };
    if !caller.access.allows("audit.read", &log) {
        for change in &mut all.changes {
            let own = |by: &By| by.actor_id.as_ref() == Some(&caller.actor.id);
            change.by = change.by.take().filter(own);
        }
    }
    let names = names(db, &all.changes).await?;
    Ok(Json(PendingChanges {
        live_deploy_id: all.live_deploy_id,
        hidden: count - all.changes.len(),
        changes: all.changes.into_iter().map(|change| shown(change, &names)).collect(),
        not_compared: all.not_compared,
        complete: all.complete,
        on_its_way: all.on_its_way,
        without_build: is_app && all.needs_build.is_none(),
    }))
}

async fn names(
    db: &impl ConnectionTrait,
    changes: &[Pending],
) -> podnest_core::Result<HashMap<String, String>> {
    let ids: Vec<&str> =
        changes.iter().filter_map(|change| change.by.as_ref()?.actor_id.as_deref()).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let people = users::Entity::find().filter(users::Column::Id.is_in(ids.clone())).all(db).await?;
    let keys = api_keys::Entity::find().filter(api_keys::Column::Id.is_in(ids)).all(db).await?;
    let people = people.into_iter().map(|user| (user.id, user.name));
    Ok(people.chain(keys.into_iter().map(|key| (key.id, key.name))).collect())
}

fn shown(change: Pending, names: &HashMap<String, String>) -> PendingChange {
    let by = |by: By| ChangedBy {
        actor_name: by.actor_id.as_ref().and_then(|id| names.get(id).cloned()),
        actor_type: by.actor_type,
        actor_id: by.actor_id,
        at: by.at,
    };
    PendingChange {
        kind: change.kind,
        name: change.name,
        change: change.change,
        before: change.before,
        after: change.after,
        secret: change.secret,
        by: change.by.map(by),
    }
}
