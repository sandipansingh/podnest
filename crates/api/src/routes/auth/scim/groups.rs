//! `/scim/v2/Groups`, and the role that each group gives.

use axum::{
    Json,
    extract::{Path as Address, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Target,
    areas::scim::{
        CreateScimGroup, DeleteScimGroup, GroupEdit, MembersEdit, ScimRef, SetScimGroupRole,
        UpdateScimGroup,
    },
};
use podnest_db::{
    entities::{
        scim_group_members,
        scim_groups::{self, Column, Entity},
    },
    sea_orm::{
        ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::{
    answer::{ScimError, Wanted, body_error, list, location, scim_json},
    caller::ScimCaller,
    filter::{self, Path},
    read,
};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes(routes: Routes) -> Routes {
    routes
        .read(routes!(find))
        .change::<CreateScimGroup>(routes!(create))
        .read(routes!(one))
        .change::<UpdateScimGroup>(routes!(replace))
        .change::<UpdateScimGroup>(routes!(change))
        .change::<DeleteScimGroup>(routes!(delete))
        .read(routes!(list_for_dashboard))
        .change::<SetScimGroupRole>(routes!(set_role))
}

/// Groups of the company, sent by SCIM
///
/// Takes `filter`, `startIndex`, `count`, `attributes` and `excludedAttributes`, as RFC 7644 says.
#[utoipa::path(get, path = "/scim/v2/Groups", operation_id = "list_scim_groups",
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn find(
    State(state): State<AppState>,
    caller: ScimCaller,
    Query(wanted): Query<Wanted>,
) -> Result<Response, ScimError> {
    let db = state.cx.db.read();
    let ours = Entity::find().filter(Column::TeamId.eq(caller.team_id.as_str()));
    let mut rows = ours.clone();
    for (path, value) in filter::parse_optional(wanted.filter.as_deref())? {
        rows = match (path.name.as_str(), path.part.as_deref()) {
            ("id", None) => rows.filter(Column::Id.eq(value)),
            ("externalid", None) => rows.filter(Column::ExternalId.eq(value)),
            ("displayname", None) => {
                // Compared here, because SQLite only knows the small letters of English.
                let names: Vec<(String, String)> = ours
                    .clone()
                    .select_only()
                    .columns([Column::Id, Column::Name])
                    .into_tuple()
                    .all(db)
                    .await?;
                let same = |name: &str| name.to_lowercase() == value.to_lowercase();
                let ids = names.into_iter().filter(|(_, name)| same(name)).map(|(id, _)| id);
                rows.filter(Column::Id.is_in(ids))
            }
            ("members", None | Some("value")) => {
                let joined = scim_group_members::Entity::find()
                    .select_only()
                    .column(scim_group_members::Column::GroupId)
                    .filter(scim_group_members::Column::ScimUserId.eq(value))
                    .into_query();
                rows.filter(Column::Id.in_subquery(joined))
            }
            _ => return Err(filter::unknown(&path)),
        };
    }
    let total = rows.clone().count(db).await?;
    let (start, count) = wanted.page();
    let mut groups = Vec::new();
    if count > 0 {
        let rows = rows.order_by_asc(Column::Id).offset(start - 1).limit(count).all(db).await?;
        for row in rows {
            groups.push(read::group(&state, row, &wanted).await?);
        }
    }
    Ok(list(groups, total, start))
}

/// One group, sent by SCIM
#[utoipa::path(get, path = "/scim/v2/Groups/{id}", operation_id = "read_scim_group",
    params(("id" = String, Path)),
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn one(
    State(state): State<AppState>,
    caller: ScimCaller,
    Address(id): Address<String>,
    Query(wanted): Query<Wanted>,
) -> Result<Response, ScimError> {
    let group = read::one_group(&state, &caller.team_id, &id, &wanted).await?;
    Ok(scim_json(StatusCode::OK, &group))
}

/// Add a group by SCIM
#[utoipa::path(post, path = "/scim/v2/Groups", operation_id = "create_scim_group",
    request_body(content = Value, content_type = "application/scim+json"),
    responses((status = 201, body = Value, content_type = "application/scim+json")))]
async fn create(
    State(state): State<AppState>,
    caller: ScimCaller,
    Query(plan): Query<PlanOnly>,
    body: Result<Body<Value>, ApiError>,
) -> Result<Response, ScimError> {
    let action = CreateScimGroup::new(&caller.team_id, whole(body)?);
    let id = action.id.clone();
    if let Some(answer) = caller.change(&state, plan, action).await? {
        return Ok(answer);
    }
    let group = read::one_group(&state, &caller.team_id, &id, &Wanted::default()).await?;
    let mut answer = scim_json(StatusCode::CREATED, &group);
    if let Ok(place) = HeaderValue::from_str(&location(&state, &format!("/Groups/{id}"))) {
        answer.headers_mut().insert(header::LOCATION, place);
    }
    Ok(answer)
}

/// Replace a group by SCIM
///
/// What is left out stays as it is. RFC 7644 leaves that choice to the server.
#[utoipa::path(put, path = "/scim/v2/Groups/{id}", operation_id = "replace_scim_group",
    params(("id" = String, Path)),
    request_body(content = Value, content_type = "application/scim+json"),
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn replace(
    State(state): State<AppState>,
    caller: ScimCaller,
    Address(id): Address<String>,
    Query(plan): Query<PlanOnly>,
    body: Result<Body<Value>, ApiError>,
) -> Result<Response, ScimError> {
    update(&state, &caller, id, plan, whole(body)?).await
}

/// Change a group by SCIM
#[utoipa::path(patch, path = "/scim/v2/Groups/{id}", operation_id = "change_scim_group",
    params(("id" = String, Path)),
    request_body(content = Value, content_type = "application/scim+json"),
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn change(
    State(state): State<AppState>,
    caller: ScimCaller,
    Address(id): Address<String>,
    Query(plan): Query<PlanOnly>,
    body: Result<Body<Value>, ApiError>,
) -> Result<Response, ScimError> {
    let mut group = GroupEdit::default();
    for operation in filter::operations(body.map_err(body_error)?.0)? {
        let filter::Operation { kind, path, value } = operation;
        match path {
            Some(path) => set(&mut group, kind, &path, &value)?,
            None => set_all(&mut group, kind, filter::object(&value)?)?,
        }
    }
    update(&state, &caller, id, plan, group).await
}

async fn update(
    state: &AppState,
    caller: &ScimCaller,
    id: String,
    plan: PlanOnly,
    group: GroupEdit,
) -> Result<Response, ScimError> {
    let action = UpdateScimGroup { id: id.clone(), team_id: caller.team_id.clone(), group };
    if let Some(answer) = caller.change(state, plan, action).await? {
        return Ok(answer);
    }
    let group = read::one_group(state, &caller.team_id, &id, &Wanted::default()).await?;
    Ok(scim_json(StatusCode::OK, &group))
}

/// Delete a group by SCIM. Its people stay in the team
#[utoipa::path(delete, path = "/scim/v2/Groups/{id}", operation_id = "delete_scim_group",
    params(("id" = String, Path)), responses((status = 204)))]
async fn delete(
    State(state): State<AppState>,
    caller: ScimCaller,
    Address(id): Address<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<Response, ScimError> {
    let action = DeleteScimGroup { id, team_id: caller.team_id.clone() };
    let answer = caller.change(&state, plan, action).await?;
    Ok(answer.unwrap_or_else(|| StatusCode::NO_CONTENT.into_response()))
}

fn whole(body: Result<Body<Value>, ApiError>) -> Result<GroupEdit, ScimError> {
    let body = body.map_err(body_error)?.0;
    let mut group = GroupEdit::default();
    set_all(&mut group, filter::Kind::Replace, filter::object(&body)?)?;
    Ok(group)
}

fn set_all(
    group: &mut GroupEdit,
    kind: filter::Kind,
    values: &Map<String, Value>,
) -> Result<(), ScimError> {
    values.iter().try_for_each(|(name, value)| set(group, kind, &Path::parse(name), value))
}

fn set(
    group: &mut GroupEdit,
    kind: filter::Kind,
    path: &Path,
    value: &Value,
) -> Result<(), ScimError> {
    let remove = kind == filter::Kind::Remove || value.is_null();
    match path.name.as_str() {
        "displayname" if remove => {
            return Err(ScimError::new("invalidValue", "A group needs a displayName."));
        }
        "displayname" => group.name = Some(filter::text("displayName", value)?),
        "externalid" if remove => group.external_id = Some(String::new()),
        "externalid" => group.external_id = Some(filter::text("externalId", value)?),
        "members" => {
            let change = match (&path.filter, kind) {
                (Some(filter), filter::Kind::Remove) => {
                    MembersEdit::Remove(vec![filter::single_value(filter)?])
                }
                (Some(_), _) => {
                    return Err(ScimError::new(
                        "invalidPath",
                        "People can only be added or removed.",
                    ));
                }
                // Without a value, everyone goes. Entra ID names whom it means in the value.
                (None, filter::Kind::Remove) if value.is_null() => MembersEdit::Set(Vec::new()),
                (None, filter::Kind::Remove) => MembersEdit::Remove(people(value)?),
                (None, filter::Kind::Add) => MembersEdit::Add(people(value)?),
                (None, filter::Kind::Replace) => MembersEdit::Set(people(value)?),
            };
            group.members.push(change);
        }
        _ => {}
    }
    Ok(())
}

fn people(value: &Value) -> Result<Vec<String>, ScimError> {
    let people = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Array(people) => people.as_slice(),
        one => std::slice::from_ref(one),
    };
    people.iter().map(|one| filter::text("members", &one["value"])).collect()
}

/// A group that the company sent.
#[derive(Debug, Serialize, ToSchema)]
pub struct ScimGroup {
    pub id: String,
    pub team_id: String,
    pub name: String,
    /// The role that its people get in the team. Empty means that it gives none.
    pub role_id: Option<String>,
    pub people: u64,
}

/// Groups that companies sent, with their roles
#[utoipa::path(get, path = "/scim-groups", operation_id = "list_scim_group_roles",
    params(PageQuery), responses((status = 200, body = Page<ScimGroup>)))]
async fn list_for_dashboard(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<ScimGroup>> {
    let db = state.cx.db.read();
    let rows = Entity::find().filter(Column::TeamId.is_in(caller.access.team_ids()));
    let show = |row: scim_groups::Model| {
        let target = Target {
            team_id: row.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "group",
            id: Some(row.id.clone()),
        };
        caller.access.allows("sso.read", &target).then_some(ScimGroup {
            id: row.id,
            team_id: row.team_id,
            name: row.name,
            role_id: row.role_id,
            people: 0,
        })
    };
    let id_of = |row: &scim_groups::Model| row.id.clone();
    let mut page = page.read(db, rows, Column::Id, Order::OldestFirst, id_of, show).await?;
    let ids = page.items.iter().map(|group| group.id.as_str());
    let counts: Vec<(String, i64)> = scim_group_members::Entity::find()
        .select_only()
        .column(scim_group_members::Column::GroupId)
        .column_as(scim_group_members::Column::Id.count(), "people")
        .filter(scim_group_members::Column::GroupId.is_in(ids))
        .group_by(scim_group_members::Column::GroupId)
        .into_tuple()
        .all(db)
        .await?;
    for group in &mut page.items {
        let count = counts.iter().find(|(id, _)| *id == group.id);
        group.people = count.map_or(0, |(_, count)| *count as u64);
    }
    Ok(Json(page))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ScimGroupRole {
    /// Empty means that the group gives no role. It cannot be Owner.
    // It has to be there, so that a typing mistake takes no role away.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required)]
    pub role_id: Option<String>,
}

/// Pick the role that a group gives
#[utoipa::path(patch, path = "/scim-groups/{id}", operation_id = "set_scim_group_role",
    params(("id" = String, Path)), request_body = ScimGroupRole,
    responses((status = 200, body = Changed<Id>)))]
async fn set_role(
    State(state): State<AppState>,
    caller: Caller,
    Address(id): Address<String>,
    Query(plan): Query<PlanOnly>,
    Body(role): Body<ScimGroupRole>,
) -> Result<ChangeAnswer<ScimRef>, ApiError> {
    caller.change(&state, plan, SetScimGroupRole { id, role_id: role.role_id }).await
}
