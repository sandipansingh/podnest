//! Takes everything of the old team off a project, in the same step as the move.

use podnest_core::Result;
use podnest_db::{
    WriteTx,
    entities::{
        alerts, api_keys, backup_plans, backups, command_runs, cron_runs, crons, deploy_hooks,
        deploys, invites, members, plans, service_tags, services, settings, sources,
    },
    kinds::{PlanState, SourceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, QueryFilter,
        sea_query::Expr,
    },
    values::Json,
};

use super::found::{CUT_KEYS, Found};
use crate::{
    Cx,
    areas::{backups::service_removed, old_logs},
};

/// Looks like the ID of a team's own template, and there is none with it.
pub(super) const GONE: &str = "otpl_gone";

pub(super) async fn all(cx: &Cx, tx: &WriteTx, found: &Found) -> Result<()> {
    connections(tx, found).await?;
    backups(cx, tx, found).await?;
    access(tx, found).await?;
    older_logs(cx, tx, found).await?;
    templates(tx, found).await
}

/// They can hold what the old team worked with. Whoever has the right may read all of them.
async fn older_logs(cx: &Cx, tx: &WriteTx, found: &Found) -> Result<()> {
    for id in found.service_ids() {
        if let Some(keep) = old_logs::of(&**tx, &id).await? {
            old_logs::clear(cx, tx, &id, keep).await?;
        }
    }
    Ok(())
}

/// What was installed from a template of the old team goes on as if that was deleted. It gets no
/// updates, also not when the project comes back.
async fn templates(tx: &WriteTx, found: &Found) -> Result<()> {
    for service in found.made_from_own_templates() {
        let mut settings = service.settings.0.clone();
        // What `CUT_KEYS` names is gone by now.
        for key in CUT_KEYS {
            settings.as_object_mut().map(|fields| fields.remove(key));
        }
        settings["template"] = GONE.into();
        let id = Set(service.id.clone());
        services::ActiveModel { id, settings: Set(Json(settings)), ..Default::default() }
            .update(&**tx)
            .await?;
    }
    Ok(())
}

async fn connections(tx: &WriteTx, found: &Found) -> Result<()> {
    let ids = found.service_ids();
    sources_of(tx, &ids).await?;
    for service in &found.services {
        let mut settings = service.settings.0.clone();
        let Some(fields) = settings.as_object_mut() else { continue };
        let had = fields.len();
        fields.retain(|key, _| !CUT_KEYS.contains(&&**key));
        if fields.len() == had {
            continue;
        }
        let id = Set(service.id.clone());
        services::ActiveModel { id, settings: Set(Json(settings)), ..Default::default() }
            .update(&**tx)
            .await?;
    }
    let rows: Vec<_> = found.settings_to_cut().map(|row| &row.id).collect();
    settings::Entity::delete_many().filter(settings::Column::Id.is_in(rows)).exec(&**tx).await?;
    Ok(())
}

/// Without their connections, and so that nothing deploys by itself. The old team often still owns
/// the code, and a deploy gives that code the shared env vars of the new team. So a person of the new
/// team has to look at the source first.
async fn sources_of(tx: &WriteTx, services: &[String]) -> Result<()> {
    let all = sources::Entity::find().filter(sources::Column::ServiceId.is_in(services));
    for source in all.all(&**tx).await? {
        let (kind, repo) = match (source.kind, &source.connection_id, &source.repo) {
            // A public one follows every push that any GitHub connection of the team hears of. An
            // address on the web does not.
            (SourceKind::Github, _, Some(repo)) => {
                (SourceKind::Git, Some(format!("https://github.com/{repo}")))
            }
            // It is a name on the host of the connection. Git would take it for a path on this
            // server.
            (SourceKind::Git, Some(_), _) => (SourceKind::Git, None),
            (kind, _, repo) => (kind, repo.clone()),
        };
        sources::ActiveModel {
            id: Set(source.id),
            kind: Set(kind),
            repo: Set(repo),
            connection_id: Set(None),
            ..Default::default()
        }
        .update(&**tx)
        .await?;
    }
    Ok(())
}

/// The files are in a place of the old team. Whoever owns it could change them, so the new team
/// never restores one.
async fn backups(cx: &Cx, tx: &WriteTx, found: &Found) -> Result<()> {
    let ids = found.service_ids();
    service_removed(cx, tx, &ids).await?;
    backups::Entity::update_many()
        .col_expr(backups::Column::ServiceId, Expr::value(None::<String>))
        .col_expr(backups::Column::PlanId, Expr::value(None::<String>))
        .filter(backups::Column::ServiceId.is_in(&ids))
        .exec(&**tx)
        .await?;
    backup_plans::Entity::delete_many()
        .filter(backup_plans::Column::ServiceId.is_in(&ids))
        .exec(&**tx)
        .await?;
    deploys::Entity::update_many()
        .col_expr(deploys::Column::DatabaseBackupId, Expr::value(None::<String>))
        .filter(deploys::Column::ServiceId.is_in(&ids))
        .filter(deploys::Column::DatabaseBackupId.is_not_null())
        .exec(&**tx)
        .await?;
    Ok(())
}

/// Who could reach it from the old team, in every way that is not a role in the whole team.
async fn access(tx: &WriteTx, found: &Found) -> Result<()> {
    let ids = found.service_ids();
    let project = &found.project.id;
    let environments: Vec<_> = found.environments.iter().map(|one| &one.id).collect();
    deploy_hooks::Entity::delete_many()
        .filter(deploy_hooks::Column::ServiceId.is_in(&ids))
        .exec(&**tx)
        .await?;
    service_tags::Entity::delete_many()
        .filter(service_tags::Column::ServiceId.is_in(&ids))
        .exec(&**tx)
        .await?;
    members::Entity::delete_many()
        .filter(
            Condition::any()
                .add(members::Column::ProjectId.eq(project))
                .add(members::Column::EnvironmentId.is_in(environments.clone())),
        )
        .exec(&**tx)
        .await?;
    invites::Entity::delete_many()
        .filter(
            Condition::any()
                .add(invites::Column::ProjectId.eq(project))
                .add(invites::Column::EnvironmentId.is_in(environments)),
        )
        .exec(&**tx)
        .await?;
    api_keys::Entity::delete_many()
        .filter(api_keys::Column::ProjectId.eq(project))
        .exec(&**tx)
        .await?;
    let own = crons::Entity::find().filter(crons::Column::ServiceId.is_in(&ids)).all(&**tx).await?;
    // Only what is marked as secret was hidden in it.
    cron_runs::Entity::update_many()
        .col_expr(cron_runs::Column::Output, Expr::value(None::<String>))
        .filter(cron_runs::Column::CronId.is_in(own.iter().map(|one| &one.id)))
        .exec(&**tx)
        .await?;
    // In these a person may have typed a password. None runs now.
    command_runs::Entity::delete_many()
        .filter(command_runs::Column::ServiceId.is_in(&ids))
        .exec(&**tx)
        .await?;
    // A change that an AI of the old team asked for.
    plans::Entity::update_many()
        .col_expr(plans::Column::State, Expr::value(PlanState::Expired))
        .filter(plans::Column::ProjectId.eq(project))
        .filter(plans::Column::State.eq(PlanState::Waiting))
        .exec(&**tx)
        .await?;
    alerts::Entity::update_many()
        .col_expr(alerts::Column::TeamId, Expr::value(&found.new_team))
        .filter(alerts::Column::ServiceId.is_in(&ids))
        .exec(&**tx)
        .await?;
    Ok(())
}
