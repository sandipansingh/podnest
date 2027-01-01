//! Teams, their people, roles, invites and limits.

mod app_defaults;
mod invites;
mod limits;
mod members;
mod roles;
mod two_factor;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::teams::{self as actions, ChangeTeam, CreateTeam, DeleteTeam},
    instance_team,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{api_keys, teams},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter},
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
    let teams = Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateTeam>(routes!(create))
        .change::<ChangeTeam>(routes!(change))
        .change::<DeleteTeam>(routes!(delete));
    let teams = two_factor::add(limits::add(invites::add(roles::add(members::add(teams)))));
    app_defaults::add(teams)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub require_sso: bool,
    pub logo: Option<String>,
    pub colors: Option<Value>,
}

impl From<teams::Model> for Team {
    fn from(row: teams::Model) -> Self {
        Self {
            id: row.id,
            name: row.name,
            slug: row.slug,
            require_sso: row.require_sso,
            logo: row.logo,
            colors: row.colors.map(|colors| colors.0),
        }
    }
}

/// `?team_id=`, for lists that hold things of several teams.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OfTeam {
    /// Only what belongs to this team.
    pub team_id: Option<String>,
}

fn whole_team(team_id: &str, kind: &'static str) -> Target {
    Target { team_id: team_id.to_owned(), project_id: None, environment_id: None, kind, id: None }
}

/// The caller's teams where they have `permission` in the whole team.
fn teams_with(caller: &Caller, permission: &str) -> Vec<String> {
    let mut teams = caller.access.team_ids();
    teams.retain(|team_id| caller.access.allows(permission, &whole_team(team_id, "team")));
    teams
}

/// Whether the caller may do this for the whole install, which belongs to the first team.
async fn for_install(state: &AppState, caller: &Caller, permission: &str) -> Result<bool> {
    let team_id = instance_team(state.cx.db.read()).await?;
    Ok(caller.access.allows(permission, &whole_team(&team_id, "team")))
}

/// The teams a caller may see: their own, also with a role for only one project. Whoever may make
/// teams sees all of them, but not what is inside.
async fn visible(state: &AppState, caller: &Caller) -> Result<Condition> {
    if for_install(state, caller, "teams.create").await? {
        return Ok(Condition::all());
    }
    // A key says itself what it may see.
    let own = match caller.person() {
        Ok(_) => caller.access.team_ids(),
        Err(_) => teams_with(caller, "teams.read"),
    };
    Ok(Condition::all().add(teams::Column::Id.is_in(own)))
}

/// Teams you can see
#[utoipa::path(get, path = "/teams", operation_id = "list_teams", params(PageQuery),
    responses((status = 200, body = Page<Team>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Team>> {
    let rows = teams::Entity::find().filter(visible(&state, &caller).await?);
    let id_of = |team: &teams::Model| team.id.clone();
    let show = |team: teams::Model| Some(team.into());
    let db = state.cx.db.read();
    Ok(Json(page.read(db, rows, teams::Column::Id, Order::OldestFirst, id_of, show).await?))
}

/// One team
#[utoipa::path(get, path = "/teams/{id}", operation_id = "read_team",
    params(("id" = String, Path)), responses((status = 200, body = Team)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Team> {
    let team = teams::Entity::find_by_id(id).filter(visible(&state, &caller).await?);
    let team = team.one(state.cx.db.read()).await?.ok_or_else(|| Error::not_found("team"))?;
    Ok(Json(team.into()))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewTeam {
    pub name: String,
}

/// Create a team. You become its Owner
#[utoipa::path(post, path = "/teams", operation_id = "create_team",
    request_body = NewTeam, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewTeam>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let owner_id = match caller.person() {
        Ok(person) => person.to_owned(),
        // The person whose key it is.
        Err(_) => {
            let key = api_keys::Entity::find_by_id(&caller.actor.id).one(state.cx.db.read());
            let person = key.await?.ok_or(Error::SignedOut)?.user_id;
            person.ok_or_else(|| {
                Error::conflict("A new team needs an Owner, and this key belongs to no person.")
            })?
        }
    };
    caller.change(&state, plan, CreateTeam::new(new.name, owner_id)).await
}

/// `null` removes the logo or the colors. What is missing stays as it is.
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditTeam {
    pub name: Option<String>,
    /// Everyone must use the company login.
    pub require_sso: Option<bool>,
    /// A PNG, JPEG or WebP picture as a `data:` address, up to 150 KB.
    #[serde(default, deserialize_with = "actions::given")]
    #[schema(value_type = Option<String>)]
    pub logo: Option<Option<String>>,
    /// Names with colors such as `#ff8800`.
    #[serde(default, deserialize_with = "actions::given")]
    #[schema(value_type = Option<Value>)]
    pub colors: Option<Option<Value>>,
}

/// Change a team
#[utoipa::path(patch, path = "/teams/{id}", operation_id = "change_team",
    params(("id" = String, Path)), request_body = EditTeam,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditTeam>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let EditTeam { name, require_sso, logo, colors } = edit;
    caller.change(&state, plan, ChangeTeam { id, name, require_sso, logo, colors }).await
}

/// Delete an empty team for good
#[utoipa::path(delete, path = "/teams/{id}", operation_id = "delete_team",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteTeam { id }).await
}
