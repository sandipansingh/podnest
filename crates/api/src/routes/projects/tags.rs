//! Tags of a team, and which services have them.

use std::collections::BTreeSet;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        services::Found,
        tags::{ChangeTag, CreateTag, DeleteTag, SetServiceTags, of_service, target},
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::tags,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query,
    later::Id,
    list::{Order, PageQuery},
};

#[derive(Debug, Serialize, ToSchema)]
pub struct Tag {
    pub id: String,
    pub team_id: String,
    pub name: String,
    /// Such as `#1f6feb`
    pub color: String,
}

impl From<tags::Model> for Tag {
    fn from(row: tags::Model) -> Self {
        Self { id: row.id, team_id: row.team_id, name: row.name, color: row.color }
    }
}

/// Tags of your teams
#[utoipa::path(get, path = "/tags", operation_id = "list_tags", params(PageQuery),
    responses((status = 200, body = Page<Tag>)))]
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Tag>> {
    let rows = tags::Entity::find().filter(tags::Column::TeamId.is_in(caller.access.team_ids()));
    let show = |tag: tags::Model| {
        caller.access.allows("tags.read", &target(&tag.team_id, &tag.id)).then(|| tag.into())
    };
    let id_of = |tag: &tags::Model| tag.id.clone();
    let db = state.cx.db.read();
    Ok(Json(page.read(db, rows, tags::Column::Id, Order::OldestFirst, id_of, show).await?))
}

/// One tag
#[utoipa::path(get, path = "/tags/{id}", operation_id = "read_tag",
    params(("id" = String, Path)), responses((status = 200, body = Tag)))]
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Tag> {
    let tag = tags::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let tag = tag.ok_or_else(|| Error::not_found("tag"))?;
    caller.require("tags.read", &target(&tag.team_id, &tag.id))?;
    Ok(Json(tag.into()))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewTag {
    pub team_id: String,
    pub name: String,
    /// Such as `#1f6feb`
    #[schema(example = "#1f6feb")]
    pub color: String,
}

/// Create a tag
#[utoipa::path(post, path = "/tags", operation_id = "create_tag", request_body = NewTag,
    responses((status = 200, body = Changed<Id>)))]
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewTag>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateTag::new(new.team_id, new.name, new.color)).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditTag {
    pub name: Option<String>,
    pub color: Option<String>,
}

/// Change a tag
#[utoipa::path(patch, path = "/tags/{id}", operation_id = "change_tag",
    params(("id" = String, Path)), request_body = EditTag,
    responses((status = 200, body = Changed<Id>)))]
pub async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditTag>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeTag { id, name: edit.name, color: edit.color }).await
}

/// Delete a tag. Its services stay
#[utoipa::path(delete, path = "/tags/{id}", operation_id = "delete_tag",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteTag { id }).await
}

/// The tags of a service
#[utoipa::path(get, path = "/services/{id}/tags", operation_id = "read_service_tags",
    params(("id" = String, Path)), responses((status = 200, body = Vec<Tag>)))]
pub async fn of(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Vec<Tag>> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    Ok(Json(of_service(db, &id).await?.into_iter().map(Into::into).collect()))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct TagsOfService {
    /// All of them. One that is not in the list is taken away.
    pub tag_ids: BTreeSet<String>,
}

/// Give a service these tags
#[utoipa::path(put, path = "/services/{id}/tags", operation_id = "set_service_tags",
    params(("id" = String, Path)), request_body = TagsOfService,
    responses((status = 200, body = Changed<Id>)))]
pub async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<TagsOfService>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetServiceTags { service_id: id, tag_ids: new.tag_ids }).await
}
