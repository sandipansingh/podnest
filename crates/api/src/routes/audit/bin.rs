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
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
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
    /// It is inside something that was deleted after it, and that has to come back first.
    pub first: Option<BinParent>,
}

/// What something in the bin is inside of.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct BinParent {
    pub id: String,
    /// `project`, `environment` or `service`.
    pub kind: &'static str,
    /// Empty if the caller may not see it.
    pub name: Option<String>,
}

/// What was deleted in the last 7 days, newest first
///
/// What went into the bin together with a project, an environment or a service is not listed by
/// itself, because it comes back together with it. What was deleted before that is listed, and
/// `first` says what has to come back before it.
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

/// One row of any of the four tables, and where it is.
struct Thing {
    kind: BinKind,
    name: String,
    deleted_at: Option<i64>,
    /// The ID of what it is in.
    parent: Option<String>,
}

type Things = HashMap<String, Thing>;

/// All that is around it, from the inside to the outside.
fn around<'a>(things: &'a Things, thing: &'a Thing) -> impl Iterator<Item = (&'a str, &'a Thing)> {
    let next = |thing: &'a Thing| {
        let id = thing.parent.as_deref()?;
        Some((id, things.get(id)?))
    };
    std::iter::successors(next(thing), move |(_, thing)| next(thing))
}

/// Everything in the bin that the caller may see and that did not go there with something else.
async fn find(db: &impl ConnectionTrait, caller: &Caller) -> Result<Vec<BinItem>> {
    let teams = caller.access.team_ids();
    // Only these columns, because the settings of all services can be large.
    macro_rules! rows {
        ($table:ident, $parent:ident, $which:expr) => {{
            let columns = [$table::Column::Id, $table::Column::Name];
            let rows = $which
                .select_only()
                .columns(columns)
                .column($table::Column::DeletedAt)
                .column($table::Column::$parent);
            rows.into_tuple::<(String, String, Option<i64>, String)>().all(db).await?
        }};
    }
    macro_rules! ids {
        ($table:ident, $which:expr) => {
            $which.clone().select_only().column($table::Column::Id).into_query()
        };
    }
    let own = projects::Entity::find().filter(projects::Column::TeamId.is_in(teams));
    let projects = ids!(projects, own);
    let inside =
        environments::Entity::find().filter(environments::Column::ProjectId.in_subquery(projects));
    let environments = ids!(environments, inside);
    let apps =
        services::Entity::find().filter(services::Column::EnvironmentId.in_subquery(environments));
    // A database only has volumes here from before an update. They come back on its own page.
    let not_databases = apps.clone().filter(services::Column::Kind.ne(ServiceKind::Database));
    let services = ids!(services, not_databases);
    let kept = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.in_subquery(services))
        .filter(volumes::Column::DeletedAt.is_not_null());

    let mut things = Things::new();
    let mut team_of = HashMap::new();
    for (id, name, deleted_at, team_id) in rows!(projects, TeamId, own) {
        team_of.insert(id.clone(), team_id);
        things.insert(id, Thing { kind: BinKind::Project, name, deleted_at, parent: None });
    }
    for (kind, rows) in [
        (BinKind::Environment, rows!(environments, ProjectId, inside)),
        (BinKind::Service, rows!(services, EnvironmentId, apps)),
        (BinKind::Volume, rows!(volumes, ServiceId, kept)),
    ] {
        for (id, name, deleted_at, parent) in rows {
            things.insert(id, Thing { kind, name, deleted_at, parent: Some(parent) });
        }
    }

    let may_see = |id: &str, thing: &Thing| {
        let place = |kind: BinKind| {
            let itself = (thing.kind == kind).then_some(id);
            let mut others = around(&things, thing);
            itself.or_else(|| others.find(|(_, one)| one.kind == kind).map(|(id, _)| id))
        };
        let project_id = place(BinKind::Project);
        let Some(team_id) = project_id.and_then(|id| team_of.get(id)) else { return false };
        let target = Target {
            team_id: team_id.clone(),
            project_id: project_id.map(str::to_owned),
            environment_id: place(BinKind::Environment).map(str::to_owned),
            kind: thing.kind.as_str(),
            id: Some(id.to_owned()),
        };
        let permission = match thing.kind {
            BinKind::Project => "projects.read",
            BinKind::Environment => "environments.read",
            BinKind::Service => "services.read",
            BinKind::Volume => "volumes.read",
        };
        caller.access.allows(permission, &target)
    };
    let item = |(id, thing): (&String, &Thing)| {
        let deleted_at = thing.deleted_at?;
        let mut deleted = around(&things, thing).filter(|(_, one)| one.deleted_at.is_some());
        let nearest = deleted.next();
        // All that goes into the bin in one step gets the same time.
        if nearest.is_some_and(|(_, one)| one.deleted_at == thing.deleted_at) || !may_see(id, thing)
        {
            return None;
        }
        let first = deleted.last().or(nearest).map(|(id, one)| BinParent {
            id: id.to_owned(),
            kind: one.kind.as_str(),
            name: may_see(id, one).then(|| one.name.clone()),
        });
        Some(BinItem {
            id: id.clone(),
            kind: thing.kind.as_str(),
            name: thing.name.clone(),
            deleted_at,
            purged_at: deleted_at + KEPT_MS,
            first,
        })
    };
    Ok(things.iter().filter_map(item).collect())
}
