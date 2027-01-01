//! Deleting an account: one's own, or one that is in no team any more.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    delete_account::{DeleteAccount, DeleteOwnAccount, install_target},
    password::AccountRef,
};
use podnest_db::{
    entities::{members, scim_users, users},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, QueryTrait},
};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::password::Fresh;
use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .change::<DeleteOwnAccount>(routes!(delete_me))
        .read(routes!(list_without_team))
        .change::<DeleteAccount>(routes!(delete_person))
}

/// Delete your account
///
/// Refused for the last Owner of a team, and for an account that a company manages. It needs a
/// sign-in from the last 10 minutes. It cannot be undone.
#[utoipa::path(delete, path = "/me", operation_id = "delete_my_account",
    responses((status = 200, body = Changed<Id>)))]
async fn delete_me(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<AccountRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    caller.change(&state, plan, DeleteOwnAccount { user_id }).await
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PersonWithoutTeam {
    pub id: String,
    pub name: String,
    pub email: String,
}

/// Accounts that are in no team
///
/// Without those of a company's user sync. It needs every right in the first team.
#[utoipa::path(get, path = "/people/without-team", operation_id = "list_people_without_team",
    params(PageQuery), responses((status = 200, body = Page<PersonWithoutTeam>)))]
async fn list_without_team(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<PersonWithoutTeam>> {
    let db = state.cx.db.read();
    caller.require("*", &install_target(db).await?)?;
    let joined = members::Entity::find().select_only().column(members::Column::UserId);
    let synced = scim_users::Entity::find().select_only().column(scim_users::Column::UserId);
    let rows = users::Entity::find()
        .filter(users::Column::Id.not_in_subquery(joined.into_query()))
        .filter(users::Column::Id.not_in_subquery(synced.into_query()));
    let id_of = |row: &users::Model| row.id.clone();
    let show = |row: users::Model| {
        Some(PersonWithoutTeam { id: row.id, name: row.name, email: row.email })
    };
    Ok(Json(page.read(db, rows, users::Column::Id, Order::OldestFirst, id_of, show).await?))
}

/// Delete an account that is in no team
///
/// It needs every right in the first team, and a sign-in from the last 10 minutes. It cannot be
/// undone. Afterwards the email can be invited again.
#[utoipa::path(delete, path = "/people/{user_id}", operation_id = "delete_person",
    params(("user_id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_person(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
    Path(user_id): Path<String>,
) -> Result<ChangeAnswer<AccountRef>, ApiError> {
    caller.change(&state, plan, DeleteAccount { user_id }).await
}
