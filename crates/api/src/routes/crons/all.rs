//! The scheduled jobs of everything that somebody can see, in one list.

use std::collections::{HashMap, HashSet};

use axum::{Json, extract::State};
use podnest_actions::{
    Target,
    areas::{
        crons::{ON_SERVER, Owner},
        server_safety,
    },
    instance_team,
};
use podnest_core::Error;
use podnest_db::{
    entities::{cron_runs, crons, servers, services},
    kinds::{CronState, ServiceKind},
    sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect},
};
use serde::Serialize;
use utoipa::ToSchema;

use super::Cron;
use crate::{
    Answer, AppState, Caller, Page, Query,
    list::{Order, PageQuery},
    places::Places,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct CronOverview {
    pub job: Cron,
    /// Where it runs: a service, or a server itself.
    pub service: Option<CronService>,
    pub server: Option<CronServer>,
    /// Empty if it never ran, or if you may not read what its runs wrote.
    pub last_run: Option<LastCronRun>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CronService {
    pub id: String,
    pub name: String,
    pub kind: ServiceKind,
    pub project_id: String,
    pub project_name: String,
    pub environment_name: String,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CronServer {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LastCronRun {
    pub id: String,
    pub state: CronState,
    /// The time of the schedule, or when a person asked for it.
    pub due_at: i64,
}

/// Every scheduled job you can see, of services and of servers
#[utoipa::path(get, path = "/crons", operation_id = "list_crons", params(PageQuery),
    responses((status = 200, body = Page<CronOverview>)))]
pub(super) async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<CronOverview>> {
    let (db, access) = (state.cx.db.read(), &caller.access);
    let places = Places::load(db, access).await?;
    let in_services = places.with(access, "services.read", "service");
    let mut visible =
        Condition::any().add(crons::Column::ServiceId.in_subquery(Places::services(in_services)));
    let of_servers = Owner::Server { id: String::new(), instance_team: instance_team(db).await? };
    if access.allows(ON_SERVER, &of_servers.target("")) {
        visible = visible.add(crons::Column::ServerId.is_not_null());
    }
    let rows = crons::Entity::find().filter(visible);
    let (id, id_of) = (crons::Column::Id, |row: &crons::Model| row.id.clone());
    let Page { items, next } = page.read(db, rows, id, Order::OldestFirst, id_of, Some).await?;

    let mut runs_visible = HashSet::new();
    let may_read: HashSet<_> = places.with(access, "logs.read", "service").into_iter().collect();
    let ids = items.iter().filter_map(|row| row.service_id.as_deref());
    // Without the settings. Those of a Compose project can be large.
    let found: Vec<(String, String, ServiceKind, String)> = services::Entity::find()
        .select_only()
        .columns([
            services::Column::Id,
            services::Column::Name,
            services::Column::Kind,
            services::Column::EnvironmentId,
        ])
        .filter(services::Column::Id.is_in(ids))
        .into_tuple()
        .all(db)
        .await?;
    let mut of_service = HashMap::new();
    for (id, name, kind, environment_id) in found {
        let Some(place) = places.get(&environment_id) else { continue };
        if may_read.contains(&environment_id) {
            runs_visible.insert(id.clone());
        }
        let shown = CronService {
            id: id.clone(),
            name,
            kind,
            project_id: place.project.id.clone(),
            project_name: place.project.name.clone(),
            environment_name: place.environment.name.clone(),
        };
        of_service.insert(id, shown);
    }
    let ids = items.iter().filter_map(|row| row.server_id.as_deref());
    let found = servers::Entity::find().filter(servers::Column::Id.is_in(ids)).all(db).await?;
    let mut of_server = HashMap::new();
    for server in found {
        // The same as for the list of its runs.
        let target: Target = server_safety::target(db, &server.id).await?;
        let needs = server_safety::more_on_own_server(&server.id, target);
        if needs.iter().all(|(permission, target)| access.allows(permission, target)) {
            runs_visible.insert(server.id.clone());
        }
        of_server.insert(server.id.clone(), CronServer { id: server.id, name: server.name });
    }

    let owner = |row: &crons::Model| row.service_id.clone().or_else(|| row.server_id.clone());
    let with_runs =
        items.iter().filter(|row| owner(row).is_some_and(|id| runs_visible.contains(&id)));
    let mut last = last_runs(db, with_runs.map(|row| row.id.as_str())).await?;
    let show = |row: crons::Model| CronOverview {
        service: row.service_id.as_ref().and_then(|id| of_service.get(id)).cloned(),
        server: row.server_id.as_ref().and_then(|id| of_server.get(id)).cloned(),
        last_run: last.remove(&row.id),
        job: row.into(),
    };
    Ok(Json(Page { items: items.into_iter().map(show).collect(), next }))
}

/// By the ID of the job. Without what they wrote, which can be long.
async fn last_runs(
    db: &impl ConnectionTrait,
    cron_ids: impl Iterator<Item = &str>,
) -> Result<HashMap<String, LastCronRun>, Error> {
    let newest: Vec<String> = cron_runs::Entity::find()
        .select_only()
        .column_as(cron_runs::Column::Id.max(), "newest")
        .filter(cron_runs::Column::CronId.is_in(cron_ids))
        .group_by(cron_runs::Column::CronId)
        .into_tuple()
        .all(db)
        .await?;
    let rows: Vec<(String, String, CronState, i64)> = cron_runs::Entity::find()
        .select_only()
        .columns([
            cron_runs::Column::CronId,
            cron_runs::Column::Id,
            cron_runs::Column::State,
            cron_runs::Column::DueAt,
        ])
        .filter(cron_runs::Column::Id.is_in(newest))
        .into_tuple()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(cron_id, id, state, due_at)| (cron_id, LastCronRun { id, state, due_at }))
        .collect())
}
