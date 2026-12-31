//! Where messages go, and alerts.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::notifications::{
        ChangeNotificationTarget, CreateNotificationTarget, DeleteNotificationTarget, Fields,
        TargetRef, TestNotificationTarget, events_of, is_secret, only, read_settings, target_of,
    },
};
use podnest_core::{Error, Result, Secret, SecretBox};
use podnest_db::{
    entities::{alerts, environments, jobs, notification_targets, services},
    kinds::{AlertState, JobState},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, QueryTrait},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateNotificationTarget>(routes!(create))
        .change::<ChangeNotificationTarget>(routes!(change))
        .change::<DeleteNotificationTarget>(routes!(delete))
        .change::<TestNotificationTarget>(routes!(test))
        .read(routes!(list_alerts))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct NotificationTarget {
    pub id: String,
    pub team_id: String,
    pub provider: String,
    pub name: String,
    pub events: Vec<String>,
    /// The IDs of the apps and projects that it hears about. Empty means the whole team.
    pub only: Vec<String>,
    /// The fields that are filled in.
    pub settings: Vec<FilledField>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct FilledField {
    pub name: String,
    pub secret: bool,
    /// Empty for a secret one, which is never shown again.
    pub value: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewNotificationTarget {
    pub team_id: String,
    pub provider: String,
    pub name: String,
    /// The fields that `GET /providers` names
    pub settings: BTreeMap<String, Value>,
    /// Such as `site.down`, `site.*` for all about sites, or `*` for everything. Only
    /// `deploy.live`, for a deploy that worked, must be named itself. An empty list
    /// pauses it.
    pub events: Vec<String>,
    /// The IDs of apps and projects. Then it hears only about these and the previews of these
    /// apps, and nothing about servers. Leave it out for the whole team.
    pub only: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditNotificationTarget {
    pub name: Option<String>,
    /// Only the fields that change. The others keep their values, and `null` empties one. If one
    /// that is not secret changes, such as the address, fill in the secret ones again too.
    pub settings: Option<BTreeMap<String, Value>>,
    pub events: Option<Vec<String>>,
    /// The IDs of apps and projects. An empty list means the whole team.
    pub only: Option<Vec<String>>,
}

fn show(
    secrets: &SecretBox,
    row: notification_targets::Model,
    only: Vec<String>,
) -> Result<NotificationTarget> {
    let settings = read_settings(secrets, &row)?.into_iter().filter_map(|(name, value)| {
        let (secret, value) = (is_secret(&row.provider, &name), value?);
        let value = (!secret).then(|| value.expose().to_owned());
        Some(FilledField { name, secret, value })
    });
    Ok(NotificationTarget {
        settings: settings.collect(),
        events: events_of(&row),
        only,
        id: row.id,
        team_id: row.team_id,
        provider: row.provider,
        name: row.name,
    })
}

/// Forms send text, but a script may send a number or a switch.
fn fields(settings: BTreeMap<String, Value>) -> Result<Fields> {
    let field = |(name, value): (String, Value)| {
        let value = match value {
            Value::Null => None,
            Value::String(text) => Some(Secret::from(text)),
            Value::Bool(_) | Value::Number(_) => Some(Secret::from(value.to_string())),
            _ => {
                let message = format!("The field {name} has a wrong value. It must be a text.");
                return Err(Error::invalid(name, message));
            }
        };
        Ok((name, value))
    };
    settings.into_iter().map(field).collect()
}

/// Places for messages
#[utoipa::path(get, path = "/notification-targets", operation_id = "list_notification_targets",
    params(PageQuery), responses((status = 200, body = Page<NotificationTarget>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<NotificationTarget>> {
    let rows = notification_targets::Entity::find()
        .filter(notification_targets::Column::TeamId.is_in(caller.access.team_ids()));
    let visible = |row: notification_targets::Model| {
        caller.access.allows("notifications.read", &target_of(&row.team_id, &row.id)).then_some(row)
    };
    let db = state.cx.db.read();
    let id = notification_targets::Column::Id;
    let page = page.read(db, rows, id, Order::OldestFirst, |row| row.id.clone(), visible).await?;
    let mut only = only::of_all(db, page.items.iter().map(|row| &*row.id)).await?;
    let items = page.items.into_iter().map(|row| {
        let only = only.remove(&row.id).unwrap_or_default();
        show(&state.cx.secrets, row, only)
    });
    Ok(Json(Page { items: items.collect::<Result<_>>()?, next: page.next }))
}

/// One place for messages
#[utoipa::path(get, path = "/notification-targets/{id}", operation_id = "read_notification_target",
    params(("id" = String, Path)), responses((status = 200, body = NotificationTarget)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<NotificationTarget> {
    let row = notification_targets::Entity::find_by_id(id)
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("notification target"))?;
    caller.require("notifications.read", &target_of(&row.team_id, &row.id))?;
    let only = only::of(state.cx.db.read(), &row.id).await?;
    Ok(Json(show(&state.cx.secrets, row, only)?))
}

/// Add a place for messages
#[utoipa::path(post, path = "/notification-targets", operation_id = "create_notification_target",
    request_body = NewNotificationTarget, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewNotificationTarget>,
) -> Result<ChangeAnswer<TargetRef>, ApiError> {
    let settings = fields(new.settings)?;
    let action = CreateNotificationTarget::new(
        new.team_id,
        new.provider,
        new.name,
        settings,
        new.events,
        new.only.unwrap_or_default(),
    );
    caller.change(&state, plan, action).await
}

/// Change a place for messages
#[utoipa::path(patch, path = "/notification-targets/{id}",
    operation_id = "change_notification_target", params(("id" = String, Path)),
    request_body = EditNotificationTarget, responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditNotificationTarget>,
) -> Result<ChangeAnswer<TargetRef>, ApiError> {
    let settings = fields(edit.settings.unwrap_or_default())?;
    let action = ChangeNotificationTarget::new(id, edit.name, settings, edit.events, edit.only);
    caller.change(&state, plan, action).await
}

/// Remove a place for messages
#[utoipa::path(delete, path = "/notification-targets/{id}",
    operation_id = "delete_notification_target", params(("id" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<TargetRef>, ApiError> {
    caller.change(&state, plan, DeleteNotificationTarget { id }).await
}

/// How long a person waits for the result of a test.
const WAIT_FOR_TEST: Duration = Duration::from_secs(10);

#[derive(Debug, Serialize, ToSchema)]
pub struct TestResult {
    pub id: String,
    /// `false` if it is still on its way after 10 seconds.
    pub arrived: bool,
}

/// Send a test message
///
/// Answers when it has arrived. If the provider refuses it, the error says why.
#[utoipa::path(post, path = "/notification-targets/{id}/test",
    operation_id = "test_notification_target", params(("id" = String, Path)),
    responses((status = 200, body = Changed<TestResult>)))]
async fn test(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<TestResult>, ApiError> {
    let done = match caller.change(&state, plan, TestNotificationTarget { id }).await? {
        ChangeAnswer::Done(done) => done,
        ChangeAnswer::Preview(change) => return Ok(ChangeAnswer::Preview(change)),
        ChangeAnswer::Waiting { plan_id, change } => {
            return Ok(ChangeAnswer::Waiting { plan_id, change });
        }
    };
    let wait = wait_for(&state, &done.value.job_id);
    let arrived = match tokio::time::timeout(WAIT_FOR_TEST, wait).await {
        Ok(result) => result.map(|()| true)?,
        Err(_) => false,
    };
    let value = TestResult { id: done.value.id, arrived };
    Ok(ChangeAnswer::Done(Changed { value, audit_event_id: done.audit_event_id }))
}

/// Waits until `engine` has finished a job.
async fn wait_for(state: &AppState, job_id: &str) -> Result<()> {
    loop {
        let job = jobs::Entity::find_by_id(job_id).one(state.cx.db.read()).await?;
        let job = job.ok_or_else(|| Error::not_found("job"))?;
        match job.state {
            JobState::Done => return Ok(()),
            JobState::Failed | JobState::Canceled => {
                let reason = job.error.unwrap_or_else(|| "It was stopped.".to_owned());
                return Err(Error::conflict(format!("The message did not arrive. {reason}")));
            }
            JobState::Waiting | JobState::Running => {}
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Alert {
    pub id: String,
    pub team_id: String,
    pub service_id: Option<String>,
    pub server_id: Option<String>,
    /// `site.down`, `disk.full` or `server.lost`
    pub rule: String,
    pub state: AlertState,
    pub opened_at: i64,
    pub closed_at: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct AlertQuery {
    /// Only the open or only the closed ones.
    state: Option<AlertState>,
}

/// Alerts, newest first
#[utoipa::path(get, path = "/alerts", operation_id = "list_alerts",
    params(PageQuery, AlertQuery), responses((status = 200, body = Page<Alert>)))]
async fn list_alerts(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(only): Query<AlertQuery>,
) -> Answer<Page<Alert>> {
    let db = state.cx.db.read();
    let teams = caller.access.team_ids();
    let mut rows = alerts::Entity::find().filter(alerts::Column::TeamId.is_in(teams));
    if let Some(state) = only.state {
        rows = rows.filter(alerts::Column::State.eq(state));
    }
    // Somebody who only sees one project gets only the alerts of its sites.
    let service_ids = rows.clone().select_only().column(alerts::Column::ServiceId);
    let places: HashMap<String, String> =
        services::Entity::find()
            .select_only()
            .column(services::Column::Id)
            .filter(services::Column::Id.in_subquery(
                service_ids.filter(alerts::Column::ServiceId.is_not_null()).into_query(),
            ))
            .column(services::Column::EnvironmentId)
            .into_tuple::<(String, String)>()
            .all(db)
            .await?
            .into_iter()
            .collect();
    let projects: HashMap<String, String> = environments::Entity::find()
        .select_only()
        .columns([environments::Column::Id, environments::Column::ProjectId])
        .filter(environments::Column::Id.is_in(places.values()))
        .into_tuple::<(String, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let visible = |row: alerts::Model| {
        let environment_id = row.service_id.as_ref().and_then(|id| places.get(id)).cloned();
        let target = Target {
            team_id: row.team_id.clone(),
            project_id: environment_id.as_ref().and_then(|id| projects.get(id).cloned()),
            environment_id,
            kind: "alert",
            id: Some(row.id.clone()),
        };
        caller.access.allows("alerts.read", &target).then_some(Alert {
            id: row.id,
            team_id: row.team_id,
            service_id: row.service_id,
            server_id: row.server_id,
            rule: row.rule,
            state: row.state,
            opened_at: row.opened_at,
            closed_at: row.closed_at,
        })
    };
    let id = alerts::Column::Id;
    Ok(Json(page.read(db, rows, id, Order::NewestFirst, |row| row.id.clone(), visible).await?))
}
