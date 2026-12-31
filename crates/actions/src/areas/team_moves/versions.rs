//! Versions of apps that hold env vars of the old team.
//!
//! A version keeps the env vars that it was built with. Whoever may use a running one can read them
//! in its terminal, and an earlier one runs again when somebody goes back to it.

use std::collections::HashSet;

use podnest_core::Result;
use podnest_db::{
    WriteTx,
    entities::{deploys, env_vars, services},
    kinds::{DeployState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        QueryOrder, sea_query::Expr,
    },
};

use super::found::{InUse, environments_of, services_of};
use crate::{
    Cx,
    areas::{deploys::open_env, env_vars::open},
};

/// The names of the env vars in a version whose value the project does not have itself. Closed by
/// default: a value that nobody can place, such as a shared one that was changed since, counts as
/// one of the old team.
async fn from_outside(
    cx: &Cx,
    db: &impl ConnectionTrait,
    (project_id, service): (&str, &services::Model),
    version: &deploys::Model,
) -> Result<Vec<String>> {
    let env = open_env(cx, version)?;
    if env.is_empty() {
        return Ok(Vec::new());
    }
    let rows = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeId.is_in([project_id, &service.environment_id, &service.id]))
        .filter(env_vars::Column::ConnectionId.is_null());
    let mut own = HashSet::from([String::new()]);
    for row in rows.all(db).await? {
        own.extend(open(cx, &row)?.map(|value| value.expose().to_owned()));
    }
    let outside = env
        .into_iter()
        .filter(|(_, value)| value.store.is_some() || !own.contains(value.value.expose()));
    Ok(outside.map(|(name, _)| name).collect())
}

/// Versions of one-click services never get the shared env vars of their team.
fn can_hold(service: &services::Model) -> bool {
    service.kind != ServiceKind::Template
}

/// What stops the move, as sentences. They name env vars and never their values.
pub(super) async fn live_problems(
    cx: &Cx,
    tx: &WriteTx,
    in_use: &[InUse<'_>],
) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    for InUse { service, environment } in in_use {
        let Some(live) = service.live_deploy_id.as_ref().filter(|_| can_hold(service)) else {
            continue;
        };
        let Some(live) = deploys::Entity::find_by_id(live).one(&**tx).await? else { continue };
        let place = (&*environment.project_id, *service);
        let names = from_outside(cx, &**tx, place, &live).await?;
        if !names.is_empty() {
            problems.push(format!(
                "\"{}\" runs with values that are not the project's own: {}. Give the project its \
                 own values for them, and deploy again.",
                service.name,
                names.join(", "),
            ));
        }
    }
    Ok(problems)
}

/// All versions that nobody may go back to after the move, oldest first. Those that run are not
/// among them. For something in the bin its last version is, because it would run after a restore.
///
/// Also for `engine`, which removes them.
pub async fn to_remove(
    cx: &Cx,
    db: &impl ConnectionTrait,
    project_id: &str,
) -> Result<Vec<deploys::Model>> {
    let environments = environments_of(db, project_id).await?;
    let mut found = Vec::new();
    for service in services_of(db, project_id).await?.iter().filter(|one| can_hold(one)) {
        let active = service.deleted_at.is_none()
            && environments
                .iter()
                .any(|one| one.id == service.environment_id && one.deleted_at.is_none());
        let versions = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&service.id))
            .filter(deploys::Column::EnvSealed.is_not_null())
            .order_by_asc(deploys::Column::Number);
        for version in versions.all(db).await? {
            let runs = active && service.live_deploy_id.as_ref() == Some(&version.id);
            if !runs && !from_outside(cx, db, (project_id, service), &version).await?.is_empty() {
                found.push(version);
            }
        }
    }
    Ok(found)
}

/// Only for `engine`, after the container and the image are gone. Nobody can go back to it then, and
/// its env vars are deleted.
pub async fn forget(tx: &WriteTx, deploy_id: &str) -> Result<()> {
    deploys::ActiveModel {
        id: Set(deploy_id.to_owned()),
        state: Set(DeployState::Canceled),
        reason: Set(Some(
            "It was removed before the project moved to another team, because it held env vars of \
             the old team."
                .to_owned(),
        )),
        image: Set(None),
        env_sealed: Set(None),
        ..Default::default()
    }
    .update(&**tx)
    .await?;
    // Only something in the bin can still name it.
    services::Entity::update_many()
        .col_expr(services::Column::LiveDeployId, Expr::value(None::<String>))
        .filter(services::Column::LiveDeployId.eq(deploy_id))
        .exec(&**tx)
        .await?;
    Ok(())
}
