//! What happened to an app, on one line of time: deploys, changes and alerts. It only reads what
//! other areas saved, and each part asks for the same right as the page it comes from.

mod changes;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{Target, areas::services::Found};
use podnest_core::{Error, Result, created_at_ms};
use podnest_db::{
    entities::{alerts, deploys},
    kinds::{DeployState, DeployTrigger},
    sea_orm::{
        ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        sea_query::ExprTrait,
    },
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use self::changes::Seen;
use crate::{Answer, AppState, Caller, Query, Routes};

const HOUR_MS: i64 = 60 * 60 * 1000;
const USUAL_HOURS: i64 = 24;
/// As far back as usage is kept.
const MOST_HOURS: i64 = 30 * 24;
/// Of each kind. More do not fit on a screen.
const MOST: u64 = 200;

#[derive(Debug, Serialize, ToSchema)]
pub struct Timeline {
    pub from: i64,
    pub to: i64,
    /// The newest first
    pub items: Vec<TimelineItem>,
    /// Whether something in this time was left out, because it was too much
    pub more: bool,
    /// Whether the caller may see deploys
    pub deploys: bool,
    /// Whether the caller may see alerts
    pub alerts: bool,
    /// Whose changes are here: `all`, or `own` for people who may not read the audit log
    pub changes: &'static str,
}

/// One thing that happened. Exactly one of `deploy`, `change` and `alert` is there
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct TimelineItem {
    pub id: String,
    /// When visitors first got a deploy, or when it was made if they never did. When a change was
    /// made, or an alert began
    pub at: i64,
    pub deploy: Option<TimelineDeploy>,
    pub change: Option<TimelineChange>,
    pub alert: Option<TimelineAlert>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TimelineDeploy {
    pub id: String,
    pub number: i64,
    pub state: DeployState,
    /// Whether visitors see this one now
    pub live: bool,
    pub reason: Option<String>,
    pub failed_step: Option<DeployState>,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    pub trigger: DeployTrigger,
    pub created_at: i64,
    pub live_at: Option<i64>,
}

/// A change that somebody made. It says what was changed, and never the values
#[derive(Debug, Serialize, ToSchema)]
pub struct TimelineChange {
    /// The name of the action, such as `services.change`
    pub action: String,
    /// `person`, `api_key`, `mcp` or `system`
    pub actor_type: String,
    /// The name of the person or the key today. Empty once they are gone
    pub actor_name: Option<String>,
    /// What kind of thing was changed, such as `service` or `env var`
    pub target_type: String,
    /// The name of what was changed, if it is something in the app
    pub name: Option<String>,
    /// For an env var: `service`, `environment`, `project` or `team`
    pub scope: Option<String>,
    /// What is different, such as `settings.memory_mb`
    pub fields: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TimelineAlert {
    /// `site.down`, `disk.full` or `server.lost`
    pub rule: String,
    /// Whether it is about the server that the app runs on
    pub about_server: bool,
    pub closed_at: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct HowFar {
    /// How many hours back, from 1 to 720, which are 30 days. Without it, 24
    hours: Option<i64>,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(timeline))
}

/// What happened to a service: deploys, changes and alerts
#[utoipa::path(get, path = "/services/{id}/timeline", operation_id = "read_service_timeline",
    params(("id" = String, Path), HowFar), responses((status = 200, body = Timeline)))]
async fn timeline(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(how_far): Query<HowFar>,
) -> Answer<Timeline> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let hours = how_far.hours.unwrap_or(USUAL_HOURS);
    if !(1..=MOST_HOURS).contains(&hours) {
        let message = format!("It has to be from 1 to {MOST_HOURS}.");
        return Err(Error::invalid("hours", message).into());
    }
    let to = state.cx.clock.now_ms();
    let from = to - hours * HOUR_MS;

    let access = &caller.access;
    let sees_deploys = access.allows("deploys.read", &found.place.target("deploy", ""));
    let mut parts = Vec::new();
    if sees_deploys {
        parts.push(deploys_of(db, &found, from).await?);
    }
    parts.push(alerts_of(db, &caller, &found, from).await?);
    let seen = Seen::of(&caller, &found);
    parts.push(changes::of(db, &caller, &found, seen, from).await?);

    let mut more = false;
    let mut items = Vec::new();
    for mut part in parts {
        more |= part.len() as u64 > MOST;
        part.truncate(MOST as usize);
        items.append(&mut part);
    }
    items.sort_by(|a, b| (b.at, &b.id).cmp(&(a.at, &a.id)));
    Ok(Json(Timeline {
        from,
        to,
        items,
        more,
        deploys: sees_deploys,
        alerts: access.allows("alerts.read", &found.place.target("alert", "")),
        changes: seen.word(),
    }))
}

async fn deploys_of(
    db: &impl ConnectionTrait,
    found: &Found,
    from: i64,
) -> Result<Vec<TimelineItem>> {
    let rows = || {
        deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&found.service.id))
            .limit(MOST + 1)
    };
    // One that was made long ago can have gone live again now, by going back.
    let live = rows().filter(deploys::Column::LiveAt.gte(from));
    let mut all = live.order_by_desc(deploys::Column::LiveAt).all(db).await?;
    let never = rows().filter(deploys::Column::LiveAt.is_null());
    all.extend(never.order_by_desc(deploys::Column::Number).all(db).await?);
    let show = |row: deploys::Model| {
        let created_at = created_at_ms(&row.id).unwrap_or_default();
        TimelineItem {
            at: row.live_at.unwrap_or(created_at),
            id: row.id.clone(),
            deploy: Some(TimelineDeploy {
                live: found.service.live_deploy_id.as_ref() == Some(&row.id),
                id: row.id,
                number: row.number,
                state: row.state,
                reason: row.reason,
                failed_step: row.failed_step,
                commit_sha: row.commit_sha,
                commit_message: row.commit_message,
                trigger: row.trigger,
                created_at,
                live_at: row.live_at,
            }),
            ..Default::default()
        }
    };
    let mut items: Vec<_> = all.into_iter().map(show).filter(|one| one.at >= from).collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.at));
    Ok(items)
}

/// The alerts about the app, and those about its server for people who may see them.
async fn alerts_of(
    db: &impl ConnectionTrait,
    caller: &Caller,
    found: &Found,
    from: i64,
) -> Result<Vec<TimelineItem>> {
    let team_id = &found.place.project.team_id;
    let mut about = Condition::any();
    let mut any = false;
    if caller.access.allows("alerts.read", &found.place.target("alert", "")) {
        about = about.add(alerts::Column::ServiceId.eq(&found.service.id));
        any = true;
    }
    // As in the list of alerts: a server is not a part of any project.
    let server = Target {
        team_id: team_id.clone(),
        project_id: None,
        environment_id: None,
        kind: "alert",
        id: None,
    };
    if caller.access.allows("alerts.read", &server) {
        about = about.add(alerts::Column::ServerId.eq(&found.service.server_id));
        any = true;
    }
    if !any {
        return Ok(Vec::new());
    }
    let rows = alerts::Entity::find()
        .filter(alerts::Column::TeamId.eq(team_id))
        .filter(about)
        .filter(alerts::Column::ClosedAt.is_null().or(alerts::Column::ClosedAt.gte(from)))
        .order_by_desc(alerts::Column::OpenedAt)
        .limit(MOST + 1)
        .all(db)
        .await?;
    let show = |row: alerts::Model| TimelineItem {
        id: row.id,
        at: row.opened_at,
        alert: Some(TimelineAlert {
            rule: row.rule,
            about_server: row.server_id.is_some(),
            closed_at: row.closed_at,
        }),
        ..Default::default()
    };
    Ok(rows.into_iter().map(show).collect())
}
