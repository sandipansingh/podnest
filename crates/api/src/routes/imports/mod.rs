//! Moving over from Dokploy and Coolify.

mod coolify;
mod dokploy;

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::{
        imports::RunImport,
        services::{AppSettings, MOST_COPIES},
    },
};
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
use serde_json::{Value, json};
use utoipa::ToSchema;
use utoipa_axum::routes;

use self::{
    coolify::{__path_from_coolify, from_coolify},
    dokploy::{__path_from_dokploy, from_dokploy},
};
use crate::{
    Answer, ApiError, AppState, Caller, Routes,
    routes::site_rules::{SiteBots, SiteRedirect},
};

/// For a build method that is newer than this code. It does not name the method, because the file or
/// the server can say anything there, and notes stay in the audit log.
const BUILT_BY_RAILPACK: &str =
    "It was built in a way that Podnest does not know. Here Railpack builds it.";

/// The image of Valkey. Coolify makes one when a person asks for Redis, and calls it Redis. The two
/// do not run under the same user, so Podnest has to know which one it is.
const VALKEY: &str = "valkey/valkey";

/// Whether what is called Redis there is Valkey, also from another registry.
fn is_valkey(image: &str) -> bool {
    let name = image.split('@').next().unwrap_or_default();
    let last = name.rsplit('/').next().unwrap_or_default();
    last.split(':').next() == Some("valkey")
}

/// The stage of the Dockerfile at which its build stopped. The note does not repeat it, for the same
/// reason.
fn add_stage(build: &mut Value, stage: Option<&str>, notes: &mut Vec<String>) {
    let Some(stage) = stage else { return };
    let mut with = build.clone();
    with["stage"] = stage.into();
    if AppSettings::read(&json!({ "build": with })).is_ok() {
        *build = with;
    } else {
        notes.push(
            "It built one stage of its Dockerfile, but Podnest cannot use the name of that stage. \
             Choose it in its build settings."
                .into(),
        );
    }
}

/// How many copies of an app ran. The shared part decides about an app that keeps files.
fn add_copies(
    there: Option<u64>,
    has_ports: bool,
    settings: &mut BTreeMap<String, Value>,
    notes: &mut Vec<String>,
) {
    let Some(there) = there.filter(|there| *there > 1) else { return };
    if has_ports {
        notes.push(format!(
            "It had {there} copies there. It has one here, because an app with ports of the server \
             can only have one."
        ));
        return;
    }
    let most = u64::from(MOST_COPIES);
    if there > most {
        notes.push(format!("It had {there} copies there. An app has at most {most} here."));
    }
    settings.insert("copies".to_owned(), json!(there.min(most)));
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
    /// All of them, with the whole command. They are switched off. Empty for who may not read
    /// services, and then a note says how many there are.
    #[serde(default)]
    pub scheduled_jobs: Vec<ImportedJob>,
    /// Who gets into its site, and what is different there
    #[serde(default)]
    pub site_rules: Option<ImportedRules>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportedJob {
    pub name: String,
    pub schedule: String,
    pub time_zone: String,
    pub command: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportedRules {
    pub allow_ips: Vec<String>,
    pub block_ips: Vec<String>,
    pub headers: BTreeMap<String, String>,
    /// How many bytes each page has
    pub pages: BTreeMap<String, u64>,
    #[serde(default)]
    pub redirects: Vec<SiteRedirect>,
    #[serde(default)]
    pub compress: bool,
    #[serde(default)]
    pub bots: SiteBots,
    #[serde(default)]
    pub searchable: bool,
}

pub fn routes() -> Routes {
    Routes::new()
        .change::<RunImport>(routes!(from_dokploy))
        .change::<RunImport>(routes!(from_coolify))
        .read(routes!(read))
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
    let team = team_target(made.team_id.as_deref().ok_or_else(missing)?);
    caller.require("projects.read", &team)?;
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
    let Saved { from, mut items } = serde_json::from_value(after.0.clone()).internal()?;
    // A command can hold a password, so it takes what reading the job itself takes.
    if !caller.access.allows("services.read", &team) {
        for item in items.iter_mut().filter(|item| !item.scheduled_jobs.is_empty()) {
            let count = std::mem::take(&mut item.scheduled_jobs).len();
            item.notes.push(format!("You may not see its scheduled jobs: {count}."));
        }
    }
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
