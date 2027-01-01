//! The map of a project: its services and domains, and which service uses which.
//!
//! Who uses whom is not saved anywhere. It is read from the env vars, which are secret, so the
//! answer names the env var that makes a link and never holds a value.

mod hosts;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::{
        deploys::stopped_apps,
        env_vars::open,
        services::{Reach, free_domain},
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::{databases, deploys, domains, env_vars, projects, service_servers, services},
    kinds::{DeployState, ServiceKind},
    sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
    },
};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::{
    projects::{Environment, opened_by_environments},
    servers,
    services::trouble::Trouble,
};
use crate::{Answer, AppState, Caller, Places, Routes};

#[derive(Debug, Serialize, ToSchema)]
pub struct ProjectMap {
    pub environments: Vec<Environment>,
    pub services: Vec<MapService>,
    pub domains: Vec<MapDomain>,
    pub links: Vec<MapLink>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MapService {
    pub id: String,
    pub environment_id: String,
    pub kind: ServiceKind,
    pub name: String,
    /// Only for a database, such as `postgres`
    pub engine: Option<String>,
    /// Whether visitors see one of its deploys
    pub live: bool,
    /// A person stopped it
    pub stopped: bool,
    /// Its live version crashes again and again
    pub crashing: bool,
    /// No server it runs on answers
    pub server_lost: bool,
    pub last_deploy: Option<LastDeploy>,
    /// Where it runs. Its own server comes first, and after it those with a copy of the app
    pub servers: Vec<MapServer>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MapServer {
    pub id: String,
    /// Empty if you may not see this server
    pub name: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LastDeploy {
    pub id: String,
    pub state: DeployState,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MapDomain {
    pub id: String,
    pub service_id: String,
    pub host: String,
    pub path: String,
    pub redirect_to: Option<String>,
    pub status: String,
}

/// One service uses another, because its env vars name the other one's address.
#[derive(Debug, Serialize, ToSchema)]
pub struct MapLink {
    /// The service that has the env vars
    pub from: String,
    /// The service they point to
    pub to: String,
    /// The names of the env vars, never their values
    pub env_vars: Vec<String>,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

/// The services and domains of a project, and which service uses which
#[utoipa::path(get, path = "/projects/{id}/map", operation_id = "read_project_map",
    params(("id" = String, Path)), responses((status = 200, body = ProjectMap)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ProjectMap> {
    let db = state.cx.db.read();
    let project = projects::Entity::find_by_id(&id)
        .filter(projects::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .ok_or_else(|| Error::not_found("project"))?;
    let target = Target {
        team_id: project.team_id.clone(),
        project_id: Some(id.clone()),
        environment_id: None,
        kind: "project",
        id: Some(id.clone()),
    };
    let places = Places::load(db, &caller.access).await?;
    if !opened_by_environments(&places, &caller).contains(&id) {
        caller.require("projects.read", &target)?;
    }

    // The environments of this project in which the caller has a permission.
    let with = |permission| {
        let mut ids = places.with(&caller.access, permission, "map");
        ids.retain(|at| places.get(at).is_some_and(|place| place.project.id == id));
        ids.sort();
        ids
    };
    let environments = with("environments.read");
    let mut ids = with("services.read");
    ids.retain(|id| environments.contains(id));
    let rows = services::Entity::find()
        .filter(services::Column::EnvironmentId.is_in(ids))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Id)
        .all(db)
        .await?;

    let mut domains = Vec::new();
    let readable = with("domains.read");
    for row in domains_of(db, &rows).await? {
        let service = rows.iter().find(|service| service.id == row.service_id);
        if service.is_some_and(|service| readable.contains(&service.environment_id)) {
            domains.push(row);
        }
    }
    let links = links(&state, &project, &rows, &domains, &with("env_vars.read")).await?;
    let mut last = last_deploys(db, &rows, &with("deploys.read")).await?;
    let mut engines = engines(db, &rows, &with("databases.read")).await?;

    let stopped = stopped_apps(db).await?;
    let trouble =
        Trouble::load(db, &rows.iter().collect::<Vec<_>>(), state.cx.clock.now_ms()).await?;
    let mut copies = copies(db, &rows).await?;
    let on: BTreeSet<&str> = rows
        .iter()
        .map(|row| &*row.server_id)
        .chain(copies.values().flatten().map(|id| &**id))
        .collect();
    let names = servers::names(db, &caller, &places, on).await?;

    let environments = environments.iter().filter_map(|id| places.get(id));
    let services = rows.into_iter().map(|row| MapService {
        engine: engines.remove(&row.id),
        last_deploy: last.remove(&row.id),
        live: row.live_deploy_id.is_some(),
        // Those that are no app keep it in their settings.
        stopped: stopped.contains(&row.id) || row.settings.0["stopped"] == true,
        crashing: trouble.is_crashing(&row),
        server_lost: trouble.is_lost(&row),
        servers: std::iter::once(row.server_id)
            .chain(copies.remove(&row.id).unwrap_or_default())
            .map(|id| MapServer { name: names.get(&id).cloned(), id })
            .collect(),
        id: row.id,
        environment_id: row.environment_id,
        kind: row.kind,
        name: row.name,
    });
    let domains = domains.into_iter().map(|row| MapDomain {
        id: row.id,
        service_id: row.service_id,
        host: row.host,
        path: row.path,
        redirect_to: row.redirect_to,
        status: row.status,
    });
    Ok(Json(ProjectMap {
        environments: environments.map(|place| (&place.environment).into()).collect(),
        services: services.collect(),
        domains: domains.collect(),
        links,
    }))
}

fn ids(rows: &[services::Model]) -> impl Iterator<Item = &str> {
    rows.iter().map(|row| &*row.id)
}

async fn domains_of(
    db: &impl ConnectionTrait,
    rows: &[services::Model],
) -> podnest_core::Result<Vec<domains::Model>> {
    let domains = domains::Entity::find()
        .filter(domains::Column::ServiceId.is_in(ids(rows)))
        .order_by_asc(domains::Column::Host)
        .order_by_asc(domains::Column::Path);
    Ok(domains.all(db).await?)
}

/// The other servers that run a copy of each service.
async fn copies(
    db: &impl ConnectionTrait,
    rows: &[services::Model],
) -> podnest_core::Result<HashMap<String, Vec<String>>> {
    let found = service_servers::Entity::find()
        .filter(service_servers::Column::ServiceId.is_in(ids(rows)))
        .order_by_asc(service_servers::Column::ServerId)
        .all(db)
        .await?;
    let mut copies = HashMap::<String, Vec<String>>::new();
    for row in found {
        copies.entry(row.service_id).or_default().push(row.server_id);
    }
    Ok(copies)
}

/// The kind of each database in these environments, by its service.
async fn engines(
    db: &impl ConnectionTrait,
    rows: &[services::Model],
    environments: &[String],
) -> podnest_core::Result<HashMap<String, String>> {
    let rows = rows.iter().filter(|row| environments.contains(&row.environment_id));
    let engines = databases::Entity::find()
        .select_only()
        .columns([databases::Column::ServiceId, databases::Column::Engine])
        .filter(databases::Column::ServiceId.is_in(rows.map(|row| &*row.id)));
    Ok(engines.into_tuple().all(db).await?.into_iter().collect())
}

/// The newest deploy of each service in these environments.
async fn last_deploys(
    db: &impl ConnectionTrait,
    rows: &[services::Model],
    environments: &[String],
) -> podnest_core::Result<HashMap<String, LastDeploy>> {
    let rows = rows.iter().filter(|row| environments.contains(&row.environment_id));
    let newest = deploys::Entity::find()
        .select_only()
        .column_as(deploys::Column::Id.max(), "id")
        .filter(deploys::Column::ServiceId.is_in(rows.map(|row| &*row.id)))
        .group_by(deploys::Column::ServiceId)
        .into_query();
    let found: Vec<(String, String, DeployState)> = deploys::Entity::find()
        .select_only()
        .columns([deploys::Column::ServiceId, deploys::Column::Id, deploys::Column::State])
        .filter(deploys::Column::Id.in_subquery(newest))
        .into_tuple()
        .all(db)
        .await?;
    Ok(found.into_iter().map(|(service, id, state)| (service, LastDeploy { id, state })).collect())
}

/// Which of these services uses which, by the env vars that the ones in `readable` get.
async fn links(
    state: &AppState,
    project: &projects::Model,
    rows: &[services::Model],
    domains: &[domains::Model],
    readable: &[String],
) -> podnest_core::Result<Vec<MapLink>> {
    // Databases get no env vars.
    let users: Vec<_> = rows
        .iter()
        .filter(|row| row.kind != ServiceKind::Database && readable.contains(&row.environment_id))
        .collect();
    let mut scopes = BTreeSet::from([&*project.team_id, &*project.id]);
    scopes.extend(users.iter().flat_map(|row| [&*row.environment_id, &*row.id]));
    let vars = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeId.is_in(scopes))
        .all(state.cx.db.read())
        .await?;
    let mut by_scope: HashMap<&str, Vec<(&str, BTreeSet<String>)>> = HashMap::new();
    for var in &vars {
        // One that cannot be opened links nothing, but still hides a farther one of its name.
        let hosts = match rows.iter().find(|row| Some(&row.id) == var.database_id.as_ref()) {
            Some(database) => Ok(Some(BTreeSet::from([database.slug.clone()]))),
            None => open(&state.cx, var)
                .map(|value| value.map(|value| hosts::hosts(&var.name, value.expose()))),
        };
        by_scope
            .entry(&var.scope_id)
            .or_default()
            .push((&var.name, hosts.ok().flatten().unwrap_or_default()));
    }

    let mut public: HashMap<String, &str> = HashMap::new();
    if let Some(domain) = &state.config.apps_domain {
        let apps = rows
            .iter()
            .filter(|row| row.kind == ServiceKind::App && Reach::of(row) == Reach::Public)
            .filter(|row| free_domain(Some(domain), &row.server_id).is_some());
        public.extend(
            apps.map(|row| (format!("{}.{domain}", row.slug).to_ascii_lowercase(), &*row.id)),
        );
    }
    public.extend(domains.iter().map(|row| (row.host.to_ascii_lowercase(), &*row.service_id)));
    // An environment has one private network on each server, in which the slug is the name.
    let private: HashMap<_, _> = rows
        .iter()
        .map(|row| ((&*row.environment_id, &*row.server_id, &*row.slug), &*row.id))
        .collect();

    let mut links: BTreeMap<(&str, &str), Vec<String>> = BTreeMap::new();
    for user in users {
        // The nearest one of each name counts, as in a deploy.
        let mut env = BTreeMap::new();
        for scope in [&project.team_id, &project.id, &user.environment_id, &user.id] {
            for (name, hosts) in by_scope.get(&**scope).into_iter().flatten() {
                env.insert(*name, hosts);
            }
        }
        for (name, hosts) in env {
            let near =
                |host: &str| private.get(&(&*user.environment_id, &*user.server_id, host)).copied();
            let used = hosts
                .iter()
                .filter_map(|host| near(host).or_else(|| public.get(host.as_str()).copied()));
            for id in used.collect::<BTreeSet<_>>() {
                if id != user.id {
                    links.entry((&user.id, id)).or_default().push(name.to_owned());
                }
            }
        }
    }
    let link = |((from, to), env_vars): ((&str, &str), _)| MapLink {
        from: from.to_owned(),
        to: to.to_owned(),
        env_vars,
    };
    Ok(links.into_iter().map(link).collect())
}
