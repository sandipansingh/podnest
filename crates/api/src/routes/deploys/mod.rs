//! Deploys, their logs, and going back to an earlier one.

mod all;
pub(super) mod commits;
mod logs;
mod power_all;
pub(super) mod upload;
mod waits;

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    ActorKind, Ref,
    areas::{
        backups::GoBackWithDatabase,
        deploys::{
            Addresses, ApplyEnv, CancelDeploy, CreateDeploy, DeployAll, RUNNING, ResumeDeploys,
            Rollback, StartAll, StopAll, UploadDeploy, message,
        },
        services::Found,
    },
};
use podnest_core::{Error, created_at_ms};
use podnest_db::{
    entities::{deploys, service_servers, services},
    kinds::{DeployState, DeployTrigger},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, QueryTrait},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use self::commits::CommitPages;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::Id,
    list::{Order, PageQuery},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Deploy {
    pub id: String,
    pub service_id: String,
    pub number: i64,
    pub state: DeployState,
    /// Whether visitors see this one
    pub live: bool,
    /// Why it failed
    pub reason: Option<String>,
    /// The state it was in when it failed: `queued`, `building`, `starting` or `checking`
    pub failed_step: Option<DeployState>,
    /// What it waits for while it is `queued`, such as `Waits for My Blog, deploy 2`
    #[serde(default)]
    pub waits_for: Option<String>,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    /// The page of the commit at its Git host. Empty if Podnest does not know it, such as for a
    /// repository with a deploy key, or if you may not read the connection to an own Git server
    #[serde(default)]
    pub commit_url: Option<String>,
    pub branch: Option<String>,
    /// Whether it was made from a pasted Dockerfile. `POST /services/{id}/dockerfile/show` shows it
    #[serde(default)]
    pub pasted: bool,
    pub trigger: DeployTrigger,
    pub actor_id: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ready_at: Option<i64>,
    pub live_at: Option<i64>,
    /// Its own address, such as `https://shop-k3x9q2mf7a.apps.example.com`. Empty without a
    /// certificate for all addresses of the apps domain, and once its image is removed
    pub url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDeploy {
    /// Empty means the newest one of the branch
    pub commit_sha: Option<String>,
    /// Build everything again, instead of using what earlier builds left
    pub no_cache: Option<bool>,
    /// What the list of deploys shows for it, in place of the commit's message. Up to 1000
    /// characters
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Resume {
    /// Publish the newest ready deploy now, or wait for the next push
    pub publish_newest: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct GoBack {
    /// Give the app's database the data from the time of this version too. What was saved since is
    /// taken out, and kept as a backup for 7 days
    pub with_database: Option<bool>,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .read(routes!(logs::logs))
        .change::<CreateDeploy>(routes!(create))
        .change::<DeployAll>(routes!(all::create_all))
        .change::<ApplyEnv>(routes!(apply_env))
        .change::<StopAll>(routes!(power_all::stop_all))
        .change::<StartAll>(routes!(power_all::start_all))
        .change::<CancelDeploy>(routes!(cancel))
        .change::<Rollback>(routes!(go_back))
        .change::<ResumeDeploys>(routes!(resume))
        .change::<UploadDeploy>(routes!(upload::upload))
}

impl Deploy {
    fn new(
        addresses: &Addresses,
        commits: &CommitPages,
        row: deploys::Model,
        service: &services::Model,
        waits_for: Option<String>,
    ) -> Self {
        Self {
            live: service.live_deploy_id.as_ref() == Some(&row.id),
            url: addresses.of(service, &row).map(|host| format!("https://{host}")),
            // Those of a Compose project are not called this.
            pasted: row.settings.0["dockerfile"].is_string(),
            created_at: created_at_ms(&row.id).unwrap_or_default(),
            id: row.id,
            service_id: row.service_id,
            number: row.number,
            state: row.state,
            reason: row.reason,
            failed_step: row.failed_step,
            waits_for,
            commit_url: row.commit_sha.as_ref().and_then(|sha| commits.of(&service.id, sha)),
            commit_sha: row.commit_sha,
            commit_message: row.commit_message,
            branch: row.branch,
            trigger: row.trigger,
            actor_id: row.actor_id,
            started_at: row.started_at,
            ready_at: row.ready_at,
            live_at: row.live_at,
        }
    }
}

/// Which deploys are wanted. Together they all count.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Wanted {
    /// Only those of one service
    service_id: Option<String>,
    /// Only those of one project
    project_id: Option<String>,
    /// Only those of services that are on this server now
    server_id: Option<String>,
    /// Only those that are not over yet, or only those that failed
    #[param(inline)]
    state: Option<WantedState>,
}

#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum WantedState {
    Running,
    Failed,
}

/// The deploys of services on this server, also of those that run on several.
fn on_server(server_id: &str) -> Condition {
    let own = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::ServerId.eq(server_id));
    let spread = service_servers::Entity::find()
        .select_only()
        .column(service_servers::Column::ServiceId)
        .filter(service_servers::Column::ServerId.eq(server_id));
    Condition::any()
        .add(deploys::Column::ServiceId.in_subquery(own.into_query()))
        .add(deploys::Column::ServiceId.in_subquery(spread.into_query()))
}

/// Deploys, newest first
#[utoipa::path(get, path = "/deploys", operation_id = "list_deploys",
    params(PageQuery, Wanted), responses((status = 200, body = Page<Deploy>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(wanted): Query<Wanted>,
) -> Answer<Page<Deploy>> {
    let db = state.cx.db.read();
    let places = Places::load(db, &caller.access).await?;
    let mut environments = places.with(&caller.access, "deploys.read", "deploy");
    if let Some(project_id) = wanted.project_id {
        environments
            .retain(|id| places.get(id).is_some_and(|place| place.project.id == project_id));
    }
    let seen = Places::services(environments);
    let mut rows = deploys::Entity::find().filter(deploys::Column::ServiceId.in_subquery(seen));
    if let Some(service_id) = wanted.service_id {
        rows = rows.filter(deploys::Column::ServiceId.eq(service_id));
    }
    if let Some(server_id) = wanted.server_id {
        rows = rows.filter(on_server(&server_id));
    }
    rows = match wanted.state {
        Some(WantedState::Running) => rows.filter(deploys::Column::State.is_in(RUNNING)),
        Some(WantedState::Failed) => rows.filter(deploys::Column::State.eq(DeployState::Failed)),
        None => rows,
    };
    let id_of = |row: &deploys::Model| row.id.clone();
    let page = page.read(db, rows, deploys::Column::Id, Order::NewestFirst, id_of, Some).await?;
    let ids = page.items.iter().map(|row| &*row.service_id);
    let services = services::Entity::find().filter(services::Column::Id.is_in(ids)).all(db).await?;
    let services: HashMap<&str, _> = services.iter().map(|row| (&*row.id, row)).collect();
    let addresses =
        Addresses::load(db, &state.config, state.cx.clock.now_ms(), services.keys().copied())
            .await?;
    let commits = CommitPages::load(&state.cx, &caller.access, services.keys().copied()).await?;
    let mut waits = waits::texts(db, state.cx.clock.now_ms(), &caller.access, &page.items).await?;
    // One that is gone since the first question is left out.
    let items = page.items.into_iter().filter_map(|row| {
        let service = services.get(&*row.service_id)?;
        let waits_for = waits.remove(&row.id);
        Some(Deploy::new(&addresses, &commits, row, service, waits_for))
    });
    Ok(Json(Page { items: items.collect(), next: page.next }))
}

/// One deploy
#[utoipa::path(get, path = "/deploys/{id}", operation_id = "read_deploy",
    params(("id" = String, Path)), responses((status = 200, body = Deploy)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Deploy> {
    let db = state.cx.db.read();
    let missing = || Error::not_found("deploy");
    let deploy = deploys::Entity::find_by_id(&id).one(db).await?.ok_or_else(missing)?;
    let found = Found::find_active(db, &deploy.service_id).await.map_err(|_| missing())?;
    caller.require("deploys.read", &found.place.target("deploy", &id))?;
    let addresses =
        Addresses::load(db, &state.config, state.cx.clock.now_ms(), [&*deploy.service_id]).await?;
    let commits = CommitPages::load(&state.cx, &caller.access, [&*deploy.service_id]).await?;
    let rows = [deploy];
    let mut waits = waits::texts(db, state.cx.clock.now_ms(), &caller.access, &rows).await?;
    let [deploy] = rows;
    let waits_for = waits.remove(&id);
    Ok(Json(Deploy::new(&addresses, &commits, deploy, &found.service, waits_for)))
}

/// Deploy a service
#[utoipa::path(post, path = "/services/{id}/deploys", operation_id = "create_deploy",
    params(("id" = String, Path)), request_body = NewDeploy,
    responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDeploy>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = CreateDeploy::new(id, new.commit_sha);
    action.no_cache = new.no_cache.unwrap_or_default();
    action.commit_message = message(new.message)?;
    action.actor_id = Some(caller.actor.id.clone());
    if caller.actor.kind != ActorKind::Person {
        action.trigger = DeployTrigger::Api;
    }
    caller.change(&state, plan, action).await
}

/// Give the live version of an app the env vars that are saved now, without a new build
///
/// It is a deploy of the same commit and image. Refused if the build uses one of the env vars that
/// have changed, or if anything else has changed
#[utoipa::path(post, path = "/services/{id}/apply-env", operation_id = "apply_env",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn apply_env(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = ApplyEnv::new(id);
    action.actor_id = Some(caller.actor.id.clone());
    if caller.actor.kind != ActorKind::Person {
        action.trigger = DeployTrigger::Api;
    }
    caller.change(&state, plan, action).await
}

/// Stop a deploy
#[utoipa::path(post, path = "/deploys/{id}/cancel", operation_id = "cancel_deploy",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn cancel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CancelDeploy { id }).await
}

/// Go back to this deploy
#[utoipa::path(post, path = "/deploys/{id}/rollback", operation_id = "rollback",
    params(("id" = String, Path),
        ("plan" = Option<bool>, Query, description = "Only shows what would happen")), request_body = GoBack,
    responses((status = 200, body = Changed<Id>)))]
async fn go_back(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(how): Body<GoBack>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if how.with_database == Some(true) {
        return caller.change(&state, plan, GoBackWithDatabase::new(id)).await;
    }
    caller.change(&state, plan, Rollback { deploy_id: id }).await
}

/// Let new deploys go live by themselves again after going back
#[utoipa::path(post, path = "/services/{id}/resume", operation_id = "resume_deploys",
    params(("id" = String, Path)), request_body = Resume,
    responses((status = 200, body = Changed<Id>)))]
async fn resume(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(how): Body<Resume>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = ResumeDeploys { service_id: id, publish_newest: how.publish_newest };
    caller.change(&state, plan, action).await
}
