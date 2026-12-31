//! Moving over from Dokploy and Coolify.

mod dokploy;

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::{Target, areas::imports::RunImport};
use podnest_core::{Error, OrInternal};
use podnest_db::{
    entities::{
        audit_events::{Column, Entity},
        plans,
    },
    kinds::PlanState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::routes;

use self::dokploy::{__path_from_dokploy, from_dokploy};
use crate::{
    Answer, ApiError, AppState, Caller, Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewImport {
    pub team_id: String,
    /// Address of the old install
    pub url: Option<String>,
    pub token: Option<String>,
    /// An exported file instead of an address
    pub export: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Import {
    pub id: String,
    /// `waiting` until a person approves it, `rejected`, `expired`, `failed`, `done` or `undone`
    pub state: String,
    /// The platform, such as `Dokploy`
    pub from: String,
    pub items: Vec<ImportItem>,
}

/// One thing that was found, with what is different here.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportItem {
    /// `project`, `environment`, `app`, `database` or `compose`
    pub kind: String,
    pub name: String,
    pub project: String,
    pub environment: Option<String>,
    /// `new` or `left_out`
    pub state: String,
    /// Its host name for other services in the same environment
    pub address: Option<String>,
    /// Only the names
    pub env_vars: Vec<String>,
    pub notes: Vec<String>,
}

pub fn routes() -> Routes {
    Routes::new().change::<RunImport>(routes!(from_dokploy)).read(routes!(read)).planned([
        later::change::<NewImport, Id>(Method::POST, "/imports/coolify", "Move over from Coolify"),
    ])
}

/// What an import created and what it left out
#[utoipa::path(get, path = "/imports/{id}", operation_id = "read_import",
    params(("id" = String, Path)), responses((status = 200, body = Import)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Import> {
    // The audit log already has all of it, so nothing else is saved.
    let events = Entity::find()
        .filter(Column::TargetType.eq("import"))
        .filter(Column::TargetId.eq(&id))
        .order_by_desc(Column::Sequence)
        .all(state.cx.db.read())
        .await?;
    let missing = || Error::not_found("import");
    let made = events.iter().find(|event| event.action.starts_with("imports.run"));
    let made = made.ok_or_else(missing)?;
    caller.require("projects.read", &team_target(made.team_id.as_deref().ok_or_else(missing)?))?;
    let state = match events[0].action.as_str() {
        "imports.run.waiting" => plan_state(&state, &id).await?,
        "imports.remove" => "undone",
        _ => "done",
    };
    #[derive(Deserialize)]
    struct Saved {
        from: String,
        items: Vec<ImportItem>,
    }
    let after = made.after.as_ref().ok_or_else(missing)?;
    let Saved { from, items } = serde_json::from_value(after.0.clone()).internal()?;
    Ok(Json(Import { id, state: state.to_owned(), from, items }))
}

/// What became of an import that needed a yes, and was not carried out.
async fn plan_state(state: &AppState, id: &str) -> Result<&'static str, ApiError> {
    let plan = plans::Entity::find()
        .filter(plans::Column::TargetType.eq("import"))
        .filter(plans::Column::TargetId.eq(id))
        .order_by_desc(plans::Column::Id)
        .one(state.cx.db.read())
        .await?;
    Ok(match plan {
        Some(plan) if plan.state == PlanState::Rejected => "rejected",
        Some(plan) if plan.state == PlanState::Failed => "failed",
        Some(plan) if plan.expires_at > state.cx.clock.now_ms() => "waiting",
        _ => "expired",
    })
}

fn team_target(team_id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "import",
        id: None,
    }
}
