//! What was deleted and can still come back.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::audit::{BinKind, KEPT_MS},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{audit_events, environments, projects, services, undo_steps, volumes},
    kinds::ServiceKind,
    sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        QueryTrait, sea_query::SelectStatement,
    },
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::take_back;
use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, later::Id,
    list::PageQuery,
};

const MOST: u64 = 100;
/// What the history calls the things that the bin can hold. A database is a service.
const KINDS: [&str; 5] = ["project", "environment", "service", "database", "volume"];

#[derive(Debug, Serialize, ToSchema)]
pub struct BinItem {
    pub id: String,
    /// `project`, `environment`, `service` or `volume`.
    pub kind: &'static str,
    pub name: String,
    pub deleted_at: i64,
    /// When it is gone for good.
    pub purged_at: i64,
}

/// What was deleted in the last 7 days, newest first
///
/// What went into the bin together with a project, an environment or a service is not listed by
/// itself, because it comes back together with it.
#[utoipa::path(get, path = "/bin", operation_id = "list_bin", params(PageQuery),
    responses((status = 200, body = Page<BinItem>)))]
pub async fn bin(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<BinItem>> {
    let mut items = find(state.cx.db.read(), &caller).await?;
    // Things of four tables in one list, so a page starts after a time and an ID. The bin is
    // emptied after 7 days, so it stays short enough to sort here.
    items.sort_by(|a, b| place(b).cmp(&place(a)));
    if let Some(after) = &page.after {
        let wrong = || Error::invalid("after", "This is not the `next` of another page.");
        let (at, id) = after.split_once('.').ok_or_else(wrong)?;
        let after = (at.parse::<i64>().map_err(|_| wrong())?, id);
        items.retain(|item| place(item) < after);
    }
    let limit = page.limit.unwrap_or(MOST).clamp(1, MOST) as usize;
    let more = items.len() > limit;
    items.truncate(limit);
    let next = items.last().filter(|_| more).map(|item| format!("{}.{}", item.deleted_at, item.id));
    Ok(Json(Page { items, next }))
}

fn place(item: &BinItem) -> (i64, &str) {
    (item.deleted_at, &item.id)
}

/// Take something out of the bin
///
/// This is the undo of its deletion, so it needs the same permission and is recorded in the same
/// way.
#[utoipa::path(post, path = "/bin/{id}/restore", operation_id = "restore_from_bin",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
pub async fn restore(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Value>, ApiError> {
    // Every action that puts something into the bin is taken back by one named `<area>.restore`.
    let steps = undo_steps::Entity::find()
        .select_only()
        .column(undo_steps::Column::AuditEventId)
        .filter(undo_steps::Column::Action.ends_with(".restore"))
        .filter(undo_steps::Column::UndoneByEventId.is_null())
        .filter(undo_steps::Column::ImpossibleReason.is_null())
        .into_query();
    let deletion = audit_events::Entity::find()
        .filter(audit_events::Column::TargetId.eq(id))
        // Other things, such as a server, have an undo with such a name too.
        .filter(audit_events::Column::TargetType.is_in(KINDS))
        .filter(audit_events::Column::TeamId.is_in(caller.access.team_ids()))
        .filter(audit_events::Column::Id.in_subquery(steps))
        .order_by_desc(audit_events::Column::Sequence)
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("item"))?;
    take_back(&state, &caller, plan, &deletion.id).await
}

/// Everything in the bin that the caller may see and that is not inside something in the bin.
async fn find(db: &impl ConnectionTrait, caller: &Caller) -> Result<Vec<BinItem>> {
    let teams = caller.access.team_ids();
    let active_projects: SelectStatement = projects::Entity::find()
        .select_only()
        .column(projects::Column::Id)
        .filter(projects::Column::TeamId.is_in(teams.clone()))
        .filter(projects::Column::DeletedAt.is_null())
        .into_query();
    let active_environments = environments::Entity::find()
        .select_only()
        .column(environments::Column::Id)
        .filter(environments::Column::ProjectId.in_subquery(active_projects.clone()))
        .filter(environments::Column::DeletedAt.is_null())
        .into_query();
    let active_services = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::EnvironmentId.in_subquery(active_environments.clone()))
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::Kind.ne(ServiceKind::Database))
        .into_query();

    let in_bin_projects = projects::Entity::find()
        .filter(projects::Column::TeamId.is_in(teams))
        .filter(projects::Column::DeletedAt.is_not_null())
        .all(db)
        .await?;
    let in_bin_environments = environments::Entity::find()
        .filter(environments::Column::ProjectId.in_subquery(active_projects))
        .filter(environments::Column::DeletedAt.is_not_null())
        .all(db)
        .await?;
    let in_bin_services = services::Entity::find()
        .filter(services::Column::EnvironmentId.in_subquery(active_environments))
        .filter(services::Column::DeletedAt.is_not_null())
        .all(db)
        .await?;
    // A database that is not in the bin only has volumes here from before an update. They come back on
    // its own page.
    let in_bin_volumes = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.in_subquery(active_services))
        .filter(volumes::Column::DeletedAt.is_not_null())
        .all(db)
        .await?;

    // Where each thing belongs, which decides who may see it.
    let service_ids = in_bin_volumes.iter().map(|row| &row.service_id);
    let environment_of: HashMap<String, String> = services::Entity::find()
        .filter(services::Column::Id.is_in(service_ids))
        .all(db)
        .await?
        .into_iter()
        .chain(in_bin_services.iter().cloned())
        .map(|row| (row.id, row.environment_id))
        .collect();
    let project_of: HashMap<String, String> = environments::Entity::find()
        .filter(environments::Column::Id.is_in(environment_of.values()))
        .all(db)
        .await?
        .into_iter()
        .chain(in_bin_environments.iter().cloned())
        .map(|row| (row.id, row.project_id))
        .collect();
    let team_of: HashMap<String, String> = projects::Entity::find()
        .filter(projects::Column::Id.is_in(project_of.values()))
        .all(db)
        .await?
        .into_iter()
        .chain(in_bin_projects.iter().cloned())
        .map(|row| (row.id, row.team_id))
        .collect();

    let mut items = Vec::new();
    let mut add = |kind: BinKind,
                   permission: &str,
                   id: String,
                   name: String,
                   deleted_at: Option<i64>,
                   project_id: Option<&String>,
                   environment_id: Option<&String>| {
        let Some(deleted_at) = deleted_at else { return };
        let Some(team_id) = project_id.and_then(|id| team_of.get(id)) else { return };
        let target = Target {
            team_id: team_id.clone(),
            project_id: project_id.cloned(),
            environment_id: environment_id.cloned(),
            kind: kind.as_str(),
            id: Some(id.clone()),
        };
        if caller.access.allows(permission, &target) {
            let purged_at = deleted_at + KEPT_MS;
            items.push(BinItem { id, kind: kind.as_str(), name, deleted_at, purged_at });
        }
    };
    for row in in_bin_projects {
        let project = Some(row.id.clone());
        add(
            BinKind::Project,
            "projects.read",
            row.id,
            row.name,
            row.deleted_at,
            project.as_ref(),
            None,
        );
    }
    for row in in_bin_environments {
        let (project, environment) = (Some(&row.project_id), Some(row.id.clone()));
        add(
            BinKind::Environment,
            "environments.read",
            row.id,
            row.name,
            row.deleted_at,
            project,
            environment.as_ref(),
        );
    }
    for row in in_bin_services {
        let environment = Some(&row.environment_id);
        let project = project_of.get(&row.environment_id);
        add(
            BinKind::Service,
            "services.read",
            row.id,
            row.name,
            row.deleted_at,
            project,
            environment,
        );
    }
    for row in in_bin_volumes {
        let environment = environment_of.get(&row.service_id);
        let project = environment.and_then(|id| project_of.get(id));
        add(
            BinKind::Volume,
            "volumes.read",
            row.id,
            row.name,
            row.deleted_at,
            project,
            environment,
        );
    }
    Ok(items)
}
