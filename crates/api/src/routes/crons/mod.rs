//! Scheduled jobs of services, and of the servers themselves.

mod all;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        crons::{
            ChangeAt, ChangeCron, ChangeServerCron, CreateCron, CreateServerCron, CronSpec,
            DeleteCron, DeleteServerCron, InService, ON_SERVER, OnServer, Owner, Place, RunCron,
            RunServerCron, StopCron, StopServerCron,
        },
        server_safety,
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::{cron_runs, crons},
    kinds::{CronReason, CronState},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Select},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(all::list))
        .read(routes!(list_in_service))
        .read(routes!(read_in_service))
        .read(routes!(runs_in_service))
        .change::<CreateCron>(routes!(create_in_service))
        .change::<ChangeCron>(routes!(change_in_service))
        .change::<DeleteCron>(routes!(delete_in_service))
        .change::<RunCron>(routes!(run_in_service))
        .change::<StopCron>(routes!(stop_in_service))
        .read(routes!(list_on_server))
        .read(routes!(read_on_server))
        .read(routes!(runs_on_server))
        .change::<CreateServerCron>(routes!(create_on_server))
        .change::<ChangeServerCron>(routes!(change_on_server))
        .change::<DeleteServerCron>(routes!(delete_on_server))
        .change::<RunServerCron>(routes!(run_on_server))
        .change::<StopServerCron>(routes!(stop_on_server))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Cron {
    pub id: String,
    pub name: String,
    /// Five cron fields, such as `0 3 * * *` for every day at 3.
    pub schedule: String,
    pub time_zone: String,
    pub command: String,
    /// The service inside a Compose project that runs the command.
    pub part: Option<String>,
    /// The user inside the container. Empty means that of the container.
    pub user: Option<String>,
    /// Whether the command starts without a shell, in a fresh copy of the container.
    pub no_shell: bool,
    /// Whether the command runs in a fresh copy of the container.
    pub own_copy: bool,
    /// Whether it may start while the last run still goes on.
    pub overlap: bool,
    /// Whether it runs once, late, when its time passed while the server was off.
    pub run_if_missed: bool,
    /// A run that takes longer is stopped.
    pub limit_minutes: i64,
    pub enabled: bool,
    /// Empty while it is switched off.
    pub next_at: Option<i64>,
}

impl From<crons::Model> for Cron {
    fn from(row: crons::Model) -> Self {
        Self {
            id: row.id,
            name: row.name,
            schedule: row.schedule,
            time_zone: row.time_zone,
            command: row.command,
            part: row.part,
            user: row.run_as,
            no_shell: row.no_shell,
            own_copy: row.own_copy,
            overlap: row.overlap,
            run_if_missed: row.run_if_missed,
            limit_minutes: row.limit_minutes,
            enabled: row.enabled,
            next_at: row.next_at,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewCron {
    pub name: String,
    /// Five cron fields, such as `0 3 * * *` for every day at 3.
    pub schedule: String,
    /// Such as `Asia/Kolkata`. Empty means UTC.
    pub time_zone: Option<String>,
    /// Runs in `/bin/sh`. Everyone who may see the service can read it and what it writes, so do not
    /// write a secret here, use an env var. What it leaves in the background is stopped when it
    /// ends. Only a program that leaves its session and its env vars behind, such as a service that
    /// puts itself into the background, can go on.
    pub command: String,
    /// The service inside a Compose project that runs the command. Others have none.
    pub part: Option<String>,
    /// The user inside the container that runs the command, such as `33` or `www-data`. Empty means
    /// that of the container. A server always uses root.
    pub user: Option<String>,
    /// For an image that has no `/bin/sh`. The command is then a program with its arguments, such as
    /// `/app report --all`. It starts in a fresh copy of the container, with the same env vars,
    /// volumes and limits. Names such as `$PORT` are not replaced. Only for apps and Compose
    /// projects. Empty means no.
    pub no_shell: Option<bool>,
    /// Runs the command in a fresh copy of the container, with the same env vars, volumes and limits.
    /// Then a deploy does not cut it off, and what it writes outside of a volume is gone at its end.
    /// Only for apps and Compose projects. Empty means no.
    pub own_copy: Option<bool>,
    /// Whether it may start while the last run still goes on, up to 4 at once. Empty means no.
    pub overlap: Option<bool>,
    /// Whether it runs once, late, when its time passed while the server was off. Empty means no.
    pub run_if_missed: Option<bool>,
    /// A run that takes longer is stopped. Up to 1440, and empty means 60.
    pub limit_minutes: Option<i64>,
    /// Empty means yes.
    pub enabled: Option<bool>,
}

impl From<NewCron> for CronSpec {
    fn from(new: NewCron) -> Self {
        let usual = Self::new(new.name, new.schedule, new.command);
        Self {
            time_zone: new.time_zone.unwrap_or(usual.time_zone),
            part: new.part,
            user: new.user,
            no_shell: new.no_shell.unwrap_or(usual.no_shell),
            own_copy: new.own_copy.unwrap_or(usual.own_copy),
            overlap: new.overlap.unwrap_or(usual.overlap),
            run_if_missed: new.run_if_missed.unwrap_or(usual.run_if_missed),
            limit_minutes: new.limit_minutes.unwrap_or(usual.limit_minutes),
            enabled: new.enabled.unwrap_or(usual.enabled),
            ..usual
        }
    }
}

/// Only the fields to change.
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditCron {
    pub name: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub command: Option<String>,
    pub part: Option<String>,
    /// An empty text goes back to the user of the container. Not while the job runs.
    pub user: Option<String>,
    pub no_shell: Option<bool>,
    pub own_copy: Option<bool>,
    pub overlap: Option<bool>,
    pub run_if_missed: Option<bool>,
    pub limit_minutes: Option<i64>,
    pub enabled: Option<bool>,
}

impl EditCron {
    fn into_action<P: Place>(self, id: String) -> ChangeAt<P> {
        let mut action = ChangeAt::new(id);
        action.name = self.name;
        action.schedule = self.schedule;
        action.time_zone = self.time_zone;
        action.command = self.command;
        action.part = self.part;
        action.user = self.user;
        action.no_shell = self.no_shell;
        action.own_copy = self.own_copy;
        action.overlap = self.overlap;
        action.run_if_missed = self.run_if_missed;
        action.limit_minutes = self.limit_minutes;
        action.enabled = self.enabled;
        action
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CronRun {
    pub id: String,
    pub reason: CronReason,
    pub state: CronState,
    /// The time of the schedule, or when a person asked for it.
    pub due_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i64>,
    /// Why it was skipped, stopped or failed.
    pub message: Option<String>,
    /// The end of what the command wrote. The values of env vars are replaced by `***`. It grows
    /// while the command runs.
    pub output: Option<String>,
}

impl From<cron_runs::Model> for CronRun {
    fn from(row: cron_runs::Model) -> Self {
        Self {
            id: row.id,
            reason: row.reason,
            state: row.state,
            due_at: row.due_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            exit_code: row.exit_code,
            message: row.message,
            output: row.output,
        }
    }
}

/// The service or server in the address of a request.
#[derive(Clone, Copy)]
enum At<'a> {
    Service(&'a str),
    Server(&'a str),
}

impl At<'_> {
    /// `read` is what a caller needs for a service. A server's jobs are only for who may run
    /// commands on it.
    async fn check(self, state: &AppState, caller: &Caller, read: &str) -> Result<(), Error> {
        let db = state.cx.db.read();
        let (owner, permission) = match self {
            Self::Service(id) => (Owner::find(db, Some(id), None).await?, read),
            Self::Server(id) => (Owner::find(db, None, Some(id)).await?, ON_SERVER),
        };
        caller.require(permission, &owner.target(""))
    }

    fn rows(self) -> Select<crons::Entity> {
        crons::Entity::find().filter(match self {
            Self::Service(id) => crons::Column::ServiceId.eq(id),
            Self::Server(id) => crons::Column::ServerId.eq(id),
        })
    }

    /// So that the address of a request says the truth about the job in it.
    async fn cron(self, state: &AppState, id: &str) -> Result<crons::Model, Error> {
        let row = self.rows().filter(crons::Column::Id.eq(id)).one(state.cx.db.read()).await?;
        row.ok_or_else(|| Error::not_found("scheduled job"))
    }

    async fn run(self, state: &AppState, id: &str, run: &str) -> Result<cron_runs::Model, Error> {
        let of_cron = cron_runs::Column::CronId.eq(self.cron(state, id).await?.id);
        let row = cron_runs::Entity::find_by_id(run).filter(of_cron).one(state.cx.db.read());
        row.await?.ok_or_else(|| Error::not_found("run"))
    }

    async fn list(self, state: &AppState, caller: &Caller, page: PageQuery) -> Answer<Page<Cron>> {
        self.check(state, caller, "services.read").await?;
        let (db, id) = (state.cx.db.read(), crons::Column::Id);
        let id_of = |row: &crons::Model| row.id.clone();
        let show = |row: crons::Model| Some(row.into());
        Ok(Json(page.read(db, self.rows(), id, Order::OldestFirst, id_of, show).await?))
    }

    async fn read(self, state: &AppState, caller: &Caller, id: &str) -> Answer<Cron> {
        self.check(state, caller, "services.read").await?;
        Ok(Json(self.cron(state, id).await?.into()))
    }

    async fn runs(
        self,
        state: &AppState,
        caller: &Caller,
        id: &str,
        page: PageQuery,
    ) -> Answer<Page<CronRun>> {
        self.check(state, caller, "logs.read").await?;
        // What root wrote on Podnest's own server may hold anything.
        if let Self::Server(id) = self {
            let target = server_safety::target(state.cx.db.read(), id).await?;
            for (permission, target) in server_safety::more_on_own_server(id, target) {
                caller.require(&permission, &target)?;
            }
        }
        let rows = cron_runs::Column::CronId.eq(self.cron(state, id).await?.id);
        let rows = cron_runs::Entity::find().filter(rows);
        let (db, id) = (state.cx.db.read(), cron_runs::Column::Id);
        let id_of = |row: &cron_runs::Model| row.id.clone();
        let show = |row: cron_runs::Model| Some(row.into());
        Ok(Json(page.read(db, rows, id, Order::NewestFirst, id_of, show).await?))
    }
}

/// Scheduled jobs of a service
#[utoipa::path(get, path = "/services/{id}/crons", operation_id = "list_service_crons",
    params(("id" = String, Path), PageQuery), responses((status = 200, body = Page<Cron>)))]
async fn list_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Cron>> {
    At::Service(&id).list(&state, &caller, page).await
}

/// One scheduled job of a service
#[utoipa::path(get, path = "/services/{id}/crons/{item}", operation_id = "read_service_cron",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Cron)))]
async fn read_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
) -> Answer<Cron> {
    At::Service(&id).read(&state, &caller, &item).await
}

/// The last 100 runs of a scheduled job, the newest first
#[utoipa::path(get, path = "/services/{id}/crons/{item}/runs",
    operation_id = "list_service_cron_runs",
    params(("id" = String, Path), ("item" = String, Path), PageQuery),
    responses((status = 200, body = Page<CronRun>)))]
async fn runs_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(page): Query<PageQuery>,
) -> Answer<Page<CronRun>> {
    At::Service(&id).runs(&state, &caller, &item, page).await
}

/// Run a command in a service at fixed times
#[utoipa::path(post, path = "/services/{id}/crons", operation_id = "create_service_cron",
    params(("id" = String, Path)), request_body = NewCron,
    responses((status = 200, body = Changed<Id>)))]
async fn create_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewCron>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateCron::new(id, new.into())).await
}

/// Change a scheduled job of a service
#[utoipa::path(patch, path = "/services/{id}/crons/{item}", operation_id = "change_service_cron",
    params(("id" = String, Path), ("item" = String, Path)), request_body = EditCron,
    responses((status = 200, body = Changed<Id>)))]
async fn change_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditCron>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Service(&id).cron(&state, &item).await?.id;
    caller.change(&state, plan, edit.into_action::<InService>(id)).await
}

/// Delete a scheduled job of a service. If it runs now, it is stopped
#[utoipa::path(delete, path = "/services/{id}/crons/{item}", operation_id = "delete_service_cron",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn delete_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Service(&id).cron(&state, &item).await?.id;
    caller.change(&state, plan, DeleteCron::new(id)).await
}

/// Run a scheduled job of a service now. Gives back the ID of the run
#[utoipa::path(post, path = "/services/{id}/crons/{item}/run", operation_id = "run_service_cron",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn run_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Service(&id).cron(&state, &item).await?.id;
    caller.change(&state, plan, RunCron::new(id)).await
}

/// Stop one run of a scheduled job of a service. The job runs again at its next time
#[utoipa::path(post, path = "/services/{id}/crons/{item}/runs/{run}/stop",
    operation_id = "stop_service_cron_run",
    params(("id" = String, Path), ("item" = String, Path), ("run" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn stop_in_service(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item, run)): Path<(String, String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Service(&id).run(&state, &item, &run).await?.id;
    caller.change(&state, plan, StopCron::new(id)).await
}

/// Scheduled jobs on the server itself. Only for the owner of the first team
#[utoipa::path(get, path = "/servers/{id}/crons", operation_id = "list_server_crons",
    params(("id" = String, Path), PageQuery), responses((status = 200, body = Page<Cron>)))]
async fn list_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Cron>> {
    At::Server(&id).list(&state, &caller, page).await
}

/// One scheduled job on the server itself
#[utoipa::path(get, path = "/servers/{id}/crons/{item}", operation_id = "read_server_cron",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Cron)))]
async fn read_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
) -> Answer<Cron> {
    At::Server(&id).read(&state, &caller, &item).await
}

/// The last 100 runs of a scheduled job on the server itself, the newest first
#[utoipa::path(get, path = "/servers/{id}/crons/{item}/runs",
    operation_id = "list_server_cron_runs",
    params(("id" = String, Path), ("item" = String, Path), PageQuery),
    responses((status = 200, body = Page<CronRun>)))]
async fn runs_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(page): Query<PageQuery>,
) -> Answer<Page<CronRun>> {
    At::Server(&id).runs(&state, &caller, &item, page).await
}

/// Run a command on the server itself at fixed times, as root
///
/// Only for the owner of the first team, because the command can change everything there.
#[utoipa::path(post, path = "/servers/{id}/crons", operation_id = "create_server_cron",
    params(("id" = String, Path)), request_body = NewCron,
    responses((status = 200, body = Changed<Id>)))]
async fn create_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewCron>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateServerCron::new(id, new.into())).await
}

/// Change a scheduled job on the server itself
#[utoipa::path(patch, path = "/servers/{id}/crons/{item}", operation_id = "change_server_cron",
    params(("id" = String, Path), ("item" = String, Path)), request_body = EditCron,
    responses((status = 200, body = Changed<Id>)))]
async fn change_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditCron>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Server(&id).cron(&state, &item).await?.id;
    caller.change(&state, plan, edit.into_action::<OnServer>(id)).await
}

/// Delete a scheduled job on the server itself. If it runs now, it is stopped
#[utoipa::path(delete, path = "/servers/{id}/crons/{item}", operation_id = "delete_server_cron",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn delete_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Server(&id).cron(&state, &item).await?.id;
    caller.change(&state, plan, DeleteServerCron::new(id)).await
}

/// Run a scheduled job on the server itself now. Gives back the ID of the run
#[utoipa::path(post, path = "/servers/{id}/crons/{item}/run", operation_id = "run_server_cron",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn run_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Server(&id).cron(&state, &item).await?.id;
    caller.change(&state, plan, RunServerCron::new(id)).await
}

/// Stop one run of a scheduled job on the server itself. The job runs again at its next time
#[utoipa::path(post, path = "/servers/{id}/crons/{item}/runs/{run}/stop",
    operation_id = "stop_server_cron_run",
    params(("id" = String, Path), ("item" = String, Path), ("run" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn stop_on_server(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item, run)): Path<(String, String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let id = At::Server(&id).run(&state, &item, &run).await?.id;
    caller.change(&state, plan, StopServerCron::new(id)).await
}
