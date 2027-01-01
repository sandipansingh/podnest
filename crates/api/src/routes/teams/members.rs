//! The people of a team.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::teams::{
        given,
        members::{AddMember, ChangeMember, Membership, RemoveMember},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{members, users},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::OfTeam;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list_members))
        .read(routes!(read_member))
        .change::<AddMember>(routes!(create_member))
        .change::<ChangeMember>(routes!(change_member))
        .change::<RemoveMember>(routes!(delete_member))
}

/// One role of one person. There can be several, each for another project.
#[derive(Debug, Serialize, ToSchema)]
pub struct Member {
    pub id: String,
    pub team_id: String,
    pub user_id: String,
    pub email: String,
    pub name: String,
    pub role_id: String,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
    /// When their access ends by itself. Empty means never.
    pub ends_at: Option<i64>,
}

fn target(row: &members::Model) -> Target {
    Target {
        team_id: row.team_id.clone(),
        project_id: row.project_id.clone(),
        environment_id: row.environment_id.clone(),
        kind: "member",
        id: Some(row.id.clone()),
    }
}

/// Everyone may see their own role.
fn may_read(caller: &Caller, row: &members::Model) -> bool {
    caller.access.allows("members.read", &target(row))
        || caller.access.sees_team(&row.team_id)
            && caller.person().is_ok_and(|person| person == row.user_id)
}

async fn describe(state: &AppState, rows: Vec<members::Model>) -> Result<Vec<Member>> {
    let ids = rows.iter().map(|row| row.user_id.as_str());
    let people = users::Entity::find().filter(users::Column::Id.is_in(ids));
    let people = people.all(state.cx.db.read()).await?;
    let people: HashMap<_, _> = people.into_iter().map(|user| (user.id.clone(), user)).collect();
    let show = |row: members::Model| {
        let person = people.get(&row.user_id)?;
        Some(Member {
            email: person.email.clone(),
            name: person.name.clone(),
            id: row.id,
            team_id: row.team_id,
            user_id: row.user_id,
            role_id: row.role_id,
            project_id: row.project_id,
            environment_id: row.environment_id,
            ends_at: row.ends_at,
        })
    };
    Ok(rows.into_iter().filter_map(show).collect())
}

/// Members you can see
#[utoipa::path(get, path = "/members", operation_id = "list_members", params(PageQuery, OfTeam),
    responses((status = 200, body = Page<Member>)))]
async fn list_members(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(OfTeam { team_id }): Query<OfTeam>,
) -> Answer<Page<Member>> {
    let mut rows =
        members::Entity::find().filter(members::Column::TeamId.is_in(caller.access.team_ids()));
    if let Some(team_id) = team_id {
        rows = rows.filter(members::Column::TeamId.eq(team_id));
    }
    let show = |row: members::Model| may_read(&caller, &row).then_some(row);
    let id_of = |row: &members::Model| row.id.clone();
    let db = state.cx.db.read();
    let Page { items, next } =
        page.read(db, rows, members::Column::Id, Order::OldestFirst, id_of, show).await?;
    Ok(Json(Page { items: describe(&state, items).await?, next }))
}

/// One member
#[utoipa::path(get, path = "/members/{id}", operation_id = "read_member",
    params(("id" = String, Path)), responses((status = 200, body = Member)))]
async fn read_member(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Member> {
    let missing = || Error::not_found("member");
    let row = members::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let row = row.ok_or_else(missing)?;
    if !may_read(&caller, &row) {
        caller.require("members.read", &target(&row))?;
    }
    let member = describe(&state, vec![row]).await?.pop();
    Ok(Json(member.ok_or_else(missing)?))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewMember {
    pub team_id: String,
    pub user_id: String,
    pub role_id: String,
    pub project_id: Option<String>,
    pub environment_id: Option<String>,
    /// When this role ends by itself. Empty means never.
    pub ends_at: Option<i64>,
}

/// Give someone in the team another role, such as for one project. Invite new people instead
#[utoipa::path(post, path = "/members", operation_id = "create_member",
    request_body = NewMember, responses((status = 200, body = Changed<Id>)))]
async fn create_member(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewMember>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let member = Membership {
        project_id: new.project_id,
        environment_id: new.environment_id,
        ends_at: new.ends_at,
        ..Membership::new(new.team_id, new.user_id, new.role_id)
    };
    caller.change(&state, plan, AddMember(member)).await
}

/// What is missing stays as it is.
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditMember {
    pub role_id: Option<String>,
    /// `null` means the whole team. Another project also takes the environment away.
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<String>)]
    pub project_id: Option<Option<String>>,
    /// `null` means every environment.
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<String>)]
    pub environment_id: Option<Option<String>>,
    /// When it ends by itself. `null` takes the end away.
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<i64>)]
    pub ends_at: Option<Option<i64>>,
}

/// Change someone's role, or where it counts
#[utoipa::path(patch, path = "/members/{id}", operation_id = "change_member",
    params(("id" = String, Path)), request_body = EditMember,
    responses((status = 200, body = Changed<Id>)))]
async fn change_member(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditMember>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let EditMember { role_id, project_id, environment_id, ends_at } = edit;
    let change = ChangeMember { id, role_id, project_id, environment_id, ends_at };
    caller.change(&state, plan, change).await
}

/// Take a role away. With the last one the person leaves the team
#[utoipa::path(delete, path = "/members/{id}", operation_id = "delete_member",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_member(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, RemoveMember::new(id)).await
}
